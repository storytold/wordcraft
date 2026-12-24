use super::*;

mod compare_stage0;

#[test]
fn compare_marks_changes() {
    let mut s = Session::new(Document::from_text("The cat sat.\nKeep this.\nOld line."));
    let r = s.run("review.compare", &json!({"text": "The dog sat.\nKeep this.\nNew line here."})).unwrap();
    assert!(r["changes"].as_u64().unwrap() >= 2);
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The dog sat.\nKeep this.\nNew line here.");
}

/// Top-level body blocks that are empty paragraphs.
fn empty_paras(s: &Session) -> usize {
    s.doc.body.iter().filter(|b| matches!(b.as_para(), Some(p) if p.is_empty())).count()
}

#[test]
fn compare_marks_a_whole_paragraph_and_its_mark() {
    // A whole inserted paragraph carries the insertion on its mark, not just on its runs.
    let mut s = Session::new(Document::from_text("A\nB"));
    s.run("review.compare", &json!({"text": "A\nNEW\nB"})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    let mid = s.doc.body[1].as_para().unwrap();
    assert_eq!(mid.plain_text(), "NEW");
    assert!(mid.mark.ins.is_some(), "the inserted paragraph's mark is not marked inserted");
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB");
    assert_eq!(s.doc.body.len(), 2);
    assert_eq!(empty_paras(&s), 0, "rejecting an inserted paragraph left an empty paragraph behind");
    let mut s = Session::new(Document::from_text("A\nB"));
    s.run("review.compare", &json!({"text": "A\nNEW\nB"})).unwrap();
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nNEW\nB");
    assert_eq!(s.doc.body.len(), 3);
    assert_eq!(empty_paras(&s), 0, "accepting an inserted paragraph left an empty paragraph behind");

    // A whole deleted paragraph carries the deletion on its mark.
    let mut s = Session::new(Document::from_text("A\nOLD\nB"));
    s.run("review.compare", &json!({"text": "A\nB"})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    let mid = s.doc.body[1].as_para().unwrap();
    assert_eq!(mid.plain_text(), "OLD");
    assert!(mid.mark.del.is_some(), "the deleted paragraph's mark is not marked deleted");
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB");
    assert_eq!(s.doc.body.len(), 2);
    assert_eq!(empty_paras(&s), 0, "accepting a deleted paragraph left an empty paragraph behind");
    let mut s = Session::new(Document::from_text("A\nOLD\nB"));
    s.run("review.compare", &json!({"text": "A\nB"})).unwrap();
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nOLD\nB");
    assert_eq!(s.doc.body.len(), 3);
    assert_eq!(empty_paras(&s), 0, "rejecting a deleted paragraph left an empty paragraph behind");
}

#[test]
fn resolving_a_middle_paragraph_keeps_the_caret_with_its_text() {
    for (original, revised, command) in [("A\nB\nC", "A\nNEW\nB\nC", "review.rejectAll"), ("A\nOLD\nB\nC", "A\nB\nC", "review.acceptAll")] {
        let mut s = Session::new(Document::from_text(original));
        s.run("review.compare", &json!({"text": revised})).unwrap();
        s.sel = Selection::caret(Pos::body(2, 1));
        s.run(command, &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB\nC");
        assert!(s.sel.is_collapsed());
        assert_eq!(s.sel.focus, Pos::body(1, 1), "{command} keeps the caret after B");
        s.run("text.insert", &json!({"text": "!"})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB!\nC");
    }
}

#[test]
fn resolving_all_keeps_selection_with_surviving_multibyte_text_in_the_same_paragraph() {
    for (cmd, initial) in [("review.acceptAll", "雪漢字Q"), ("review.rejectAll", "漢字Q")] {
        let mut original = Session::new(Document::from_text(initial));
        let removed = "雪".len();
        let first_kept = "漢".len();
        original.run("review.trackChanges", &json!({"value": true})).unwrap();
        if cmd == "review.acceptAll" {
            original.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, removed) };
            original.run("text.delete", &json!({})).unwrap();
        } else {
            original.sel = Selection::caret(Pos::body(0, 0));
            original.run("text.insert", &json!({"text": "雪"})).unwrap();
        }
        assert_eq!(original.doc.plain_text(StoryRef::Body), "雪漢字Q");

        for (before, after, typed) in [
            (Selection::caret(Pos::body(0, removed)), Selection::caret(Pos::body(0, 0)), "!漢字Q"),
            (
                Selection { anchor: Pos::body(0, removed + first_kept), focus: Pos::body(0, removed) },
                Selection { anchor: Pos::body(0, first_kept), focus: Pos::body(0, 0) },
                "!字Q",
            ),
        ] {
            let mut s = Session::new(original.doc.clone());
            s.sel = before;
            s.run(cmd, &json!({"stopTracking": true})).unwrap();
            assert_eq!(s.doc.plain_text(StoryRef::Body), "漢字Q", "{cmd}");
            assert_eq!(s.sel, after, "{cmd}");
            s.run("text.insert", &json!({"text": "!"})).unwrap();
            assert_eq!(s.doc.plain_text(StoryRef::Body), typed, "{cmd}");
        }
    }
}

#[test]
fn accepting_a_middle_paragraph_join_keeps_the_backward_selection() {
    let mut s = Session::new(Document::from_text("A\néDROP\nX🙂B\nC"));
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.sel = Selection { anchor: Pos::body(1, "é".len()), focus: Pos::body(2, "X".len()) };
    s.run("text.delete", &json!({})).unwrap();
    s.sel = Selection { anchor: Pos::body(2, "X🙂".len()), focus: Pos::body(1, 0) };

    s.run("review.acceptAll", &json!({"stopTracking": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\né🙂B\nC");
    assert_eq!(s.sel.anchor, Pos::body(1, "é🙂".len()));
    assert_eq!(s.sel.focus, Pos::body(1, 0));
    s.run("text.insert", &json!({"text": "Q"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nQB\nC");
}

#[test]
fn compare_marks_an_empty_paragraphs_mark() {
    // An empty inserted paragraph is stamped on its mark, though `format` skips its empty range.
    let mut s = Session::new(Document::from_text("A\nB"));
    s.run("review.compare", &json!({"text": "A\n\nB"})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    let empty = s.doc.body[1].as_para().unwrap();
    assert!(empty.is_empty());
    assert!(empty.mark.ins.is_some(), "the empty inserted paragraph's mark is not marked inserted");
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB");
    assert_eq!(s.doc.body.len(), 2);
    assert_eq!(empty_paras(&s), 0, "rejecting an empty inserted paragraph left it behind");

    // An empty deleted paragraph is stamped on its mark too.
    let mut s = Session::new(Document::from_text("A\n\nB"));
    s.run("review.compare", &json!({"text": "A\nB"})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    let empty = s.doc.body[1].as_para().unwrap();
    assert!(empty.is_empty());
    assert!(empty.mark.del.is_some(), "the empty deleted paragraph's mark is not marked deleted");
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB");
    assert_eq!(s.doc.body.len(), 2);
    assert_eq!(empty_paras(&s), 0, "accepting an empty deleted paragraph left it behind");
}

#[test]
fn compare_keeps_another_authors_deletion_stamp() {
    // A paragraph the original already carries as a tracked deletion by another author: Compare
    // must keep that author's revision on its runs and on its paragraph mark, not re-attribute
    // the block to its own deletion revision.
    let mut doc = Document::from_text("A\nOLD\nB");
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Alice", ""));
    let p = doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    for r in &mut p.runs {
        r.props.del = Some(0);
    }
    p.mark.del = Some(0);
    let mut s = Session::new(doc);
    s.run("review.compare", &json!({"text": "A\nB", "author": "Bob"})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    let mid = s.doc.body[1].as_para().unwrap();
    assert_eq!(mid.plain_text(), "OLD");
    assert!(mid.runs.iter().all(|r| r.props.del == Some(0)), "the runs' deletion was re-stamped: {:?}", mid.runs);
    assert_eq!(mid.mark.del, Some(0), "the paragraph mark's deletion was re-stamped");
    assert_eq!(s.doc.revisions.first().map(|r| (r.kind, r.author.as_str())), Some((RevisionKind::Delete, "Alice")));
}

#[test]
fn compare_terminal_inserted_paragraph_resolves_fully() {
    // A paragraph inserted at the very end is removed whole when rejected, leaving no empty
    // paragraph behind.
    let mut s = Session::new(Document::from_text("A\nB"));
    s.run("review.compare", &json!({"text": "A\nB\nC"})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB");
    assert_eq!(s.doc.body.len(), 2);
    assert_eq!(empty_paras(&s), 0, "rejecting a terminal inserted paragraph left an empty paragraph behind");
}

#[test]
fn compare_terminal_deleted_paragraph_resolves_fully() {
    // The mirror of `compare_terminal_inserted_paragraph_resolves_fully`: a paragraph deleted
    // from the very end is removed whole when accepted, leaving no empty paragraph behind.
    let mut s = Session::new(Document::from_text("A\nB\nC"));
    s.run("review.compare", &json!({"text": "A\nB"})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB");
    assert_eq!(s.doc.body.len(), 2);
    assert_eq!(empty_paras(&s), 0, "accepting a terminal deleted paragraph left an empty paragraph behind");
}

#[test]
fn resolving_a_selected_terminal_paragraph_puts_the_caret_before_it() {
    let keep = "A\nKeep this";
    // Both endpoints of the removed paragraph go to the preceding paragraph's end (#8500),
    // even if removing another paragraph subsequently shifts that paragraph up (#8913).
    for (changed, last) in [("A\nKeep this\nNEW", 2), ("A\nEarlier\nKeep this\nNEW", 3)] {
        for (orig, revised, cmd) in [(keep, changed, "review.rejectAll"), (changed, keep, "review.acceptAll")] {
            let mut s = Session::new(Document::from_text(orig));
            s.run("review.compare", &json!({"text": revised})).unwrap();
            s.run("select.range", &json!({"anchor": Pos::body(last, 0), "focus": Pos::body(last, 3)})).unwrap();
            s.run(cmd, &json!({})).unwrap();
            assert_eq!(s.doc.plain_text(StoryRef::Body), keep, "{cmd}, last block {last}");
            assert_eq!(s.sel, Selection::caret(Pos::body(1, "Keep this".len())), "{cmd}, last block {last}");
            s.run("text.insert", &json!({"text": "Z"})).unwrap();
            assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nKeep thisZ", "{cmd}, last block {last}");
        }
    }
}

#[test]
fn reject_all_keeps_an_empty_inserted_paragraph_between_tables() {
    // An empty paragraph between two tables is not the container's last block: removing it
    // would make the tables adjacent, and they would join into one on reopen. Reject All only
    // clears its mark.
    use wordcraft_doc::{Block, Paragraph, para_block};
    let mut doc = Document::from_text("");
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Alice", ""));
    let table = || std::sync::Arc::new(Block::Table(wordcraft_doc::table::Table::new(1, 1, 100.0)));
    let mut between = Paragraph::default();
    between.mark.ins = Some(0);
    doc.body = vec![table(), para_block(between), table(), para_block(Paragraph::with_text("end", Default::default()))];
    let mut s = Session::new(doc);
    s.run("review.rejectAll", &json!({})).unwrap();
    let kinds: Vec<bool> = s.doc.body.iter().map(|b| matches!(**b, Block::Table(_))).collect();
    assert_eq!(kinds, [true, false, true, false]);
    let kept = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    assert!(kept.is_empty() && kept.mark.ins.is_none(), "{kept:?}");
}

#[test]
fn compare_pins_rejecting_an_inserted_section_keeps_the_next_paragraphs_style() {
    // Pins the fixed behaviour for rejecting an inserted paragraph that carries a section
    // break. This was a known limitation recorded on `mark_block` (compare.rs): `resolve`'s
    // `remove_empty_para` refused paragraphs carrying a section, so once the inserted
    // paragraph's text was rejected the empty paragraph was joined into the next one, which
    // took its properties ("Body" came back Normal instead of its original Heading 1). Fixed
    // on main by #5734 (issue #5667): `resolve_para` now removes the section break first, so
    // the empty paragraph goes whole and the following paragraph keeps its own properties.
    // After Reject All the original is restored exactly.
    let mut original = Document::from_text("Intro\nBody");
    original.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().props.style = Some("Heading1".into());
    let mut s = Session::new(original);

    let mut rev = Document::from_text("Intro\nAppendix\nBody");
    {
        let p = rev.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
        p.props.style = Some("Normal".into());
        p.section = Some(Box::new(wordcraft_doc::section::SectionProps::default()));
    }
    rev.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(2)).unwrap().props.style = Some("Heading1".into());
    let path = std::env::temp_dir().join(format!("wc-compare-section-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();
    s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Intro\nBody");
    assert_eq!(s.doc.body.len(), 2);
    let body = s.doc.body[1].as_para().unwrap();
    assert_eq!(body.plain_text(), "Body");
    assert_eq!(body.props.style.as_deref(), Some("Heading1"), "the following paragraph keeps its own properties (fixed on main by #5734)");
}

#[test]
fn compare_pins_accepting_a_deleted_section_keeps_the_next_paragraphs_style() {
    // The Accept-side mirror of `compare_pins_rejecting_an_inserted_section_keeps_the_next_paragraphs_style`:
    // compare deletes a paragraph that carries a section break whole (original `A`, `OLD`
    // with a section break, `B`; revised `A`, `B`). Accept All goes through the same #5734
    // branch in `resolve_para` as the reject case: the section break is removed first, so
    // the emptied paragraph goes whole instead of being joined into the next one. After
    // Accept All the revised text stands exactly and `B` keeps its own properties.
    let mut original = Document::from_text("A\nOLD\nB");
    {
        let p = original.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
        p.props.style = Some("Normal".into());
        p.section = Some(Box::new(wordcraft_doc::section::SectionProps::default()));
    }
    original.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(2)).unwrap().props.style = Some("Heading1".into());
    let mut s = Session::new(original);

    let mut rev = Document::from_text("A\nB");
    rev.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().props.style = Some("Heading1".into());
    let path = std::env::temp_dir().join(format!("wc-compare-section-accept-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();
    s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(s.doc.body.len(), 3);
    let mid = s.doc.body[1].as_para().unwrap();
    assert_eq!(mid.plain_text(), "OLD");
    assert!(mid.mark.del.is_some(), "the deleted sectioned paragraph's mark is not marked deleted");
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB");
    assert_eq!(s.doc.body.len(), 2);
    assert_eq!(empty_paras(&s), 0, "accepting the deleted sectioned paragraph left it behind");
    let body = s.doc.body[1].as_para().unwrap();
    assert_eq!(body.plain_text(), "B");
    assert_eq!(body.props.style.as_deref(), Some("Heading1"), "the following paragraph keeps its own properties (fixed on main by #5734)");
}

#[test]
fn compare_keeps_terminal_paragraph_when_insertion_accepted_or_deletion_rejected() {
    // Inserted last paragraph: accepting keeps it whole.
    let mut s = Session::new(Document::from_text("A\nB"));
    s.run("review.compare", &json!({"text": "A\nB\nNEW"})).unwrap();
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB\nNEW");
    assert_eq!(s.doc.body.len(), 3);
    assert_eq!(empty_paras(&s), 0);

    // Deleted last paragraph: rejecting keeps it whole.
    let mut s = Session::new(Document::from_text("A\nB\nOLD"));
    s.run("review.compare", &json!({"text": "A\nB"})).unwrap();
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A\nB\nOLD");
    assert_eq!(s.doc.body.len(), 3);
    assert_eq!(empty_paras(&s), 0);
}

#[test]
fn compare_keeps_the_only_paragraphs_mark() {
    let mut s = Session::new(Document::from_text(""));
    s.doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, s.author.clone(), ""));
    s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().mark.ins = Some(0);
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.body.len(), 1);
    assert!(s.doc.body[0].as_para().unwrap().mark.ins.is_none());
}

#[test]
fn compare_options_ignore_case_and_white_space() {
    let original = "The Cat sat.\nTwo  spaces here.";
    let revised = "The cat sat.\nTwo spaces here.";
    // By default both differences are changes.
    let mut s = Session::new(Document::from_text(original));
    let r = s.run("review.compare", &json!({"text": revised, "author": "Reviewer"})).unwrap();
    assert_eq!(r["changes"], 2);
    assert!(s.doc.revisions.iter().any(|x| x.author == "Reviewer"));
    // Ignoring case and white space: no changes, and the result reads as the revised text.
    let mut s = Session::new(Document::from_text(original));
    let r = s.run("review.compare", &json!({"text": revised, "caseChanges": false, "whiteSpace": false})).unwrap();
    assert_eq!(r["changes"], 0);
    assert_eq!(s.doc.plain_text(StoryRef::Body), revised);
    // Character level marks only the changed letters.
    let mut s = Session::new(Document::from_text("colour"));
    s.run("review.compare", &json!({"text": "color", "level": "character"})).unwrap();
    let p = s.doc.body[0].as_para().unwrap();
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "u");
    // Two dates that happen to share digits in a different order ("01.09.2026" vs
    // "19.10.2026") must come out as one clean replacement, not a scrambled chain of
    // single-character deletions and insertions wherever a digit coincidentally recurs.
    let mut s = Session::new(Document::from_text("zawarta w dniu 01.09.2026 pomiędzy:"));
    s.run("review.compare", &json!({"text": "zawarta w dniu 19.10.2026 pomiędzy:", "level": "character"})).unwrap();
    let p = s.doc.body[0].as_para().unwrap();
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    let inserted: String = p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "01.09");
    assert_eq!(inserted, "19.10");
    assert_eq!(p.run_ranges().filter(|(_, c)| c.del.is_some()).count(), 1, "one clean deleted run, not several scattered ones");
    assert_eq!(p.run_ranges().filter(|(_, c)| c.ins.is_some()).count(), 1, "one clean inserted run, not several scattered ones");
    // Formatting differences become formatting changes.
    let mut s = Session::new(Document::from_text("Same words."));
    let mut rev = Document::from_text("Same words.");
    rev.format_range(&rev.start_of(StoryRef::Body), &rev.end_of(StoryRef::Body), &|c| c.bold = Some(true)).unwrap();
    let path = std::env::temp_dir().join(format!("wc-compare-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();
    let r = s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(r["changes"], 1);
    assert!(s.doc.revisions.iter().any(|x| x.kind == RevisionKind::Format));
}

#[test]
fn collapse_noise_matches_merges_short_interior_runs_but_keeps_prefix_suffix() {
    // "01.09" vs "19.10": a pure LCS finds a scrambled chain of single-character matches
    // ('1', '.', '0') threaded through what a reader expects to be one clean replacement.
    let ops = lcs_ops(&['0', '1', '.', '0', '9'], &['1', '9', '.', '1', '0'], &mut { u64::MAX });
    assert!(ops.contains(&Op::Same), "the raw LCS does find spurious matches here, or this test proves nothing");
    assert_eq!(collapse_noise_matches(&ops), vec![Op::Del, Op::Del, Op::Del, Op::Del, Op::Del, Op::Ins, Op::Ins, Op::Ins, Op::Ins, Op::Ins]);
    // A plain single-character replacement flanked by a real common prefix and suffix has no
    // interior match to begin with (the DP's middle is pure delete/insert), so it's untouched.
    let ops = lcs_ops(&['a', 'b', 'c', 'x', 'd', 'e', 'f'], &['a', 'b', 'c', 'y', 'd', 'e', 'f'], &mut { u64::MAX });
    assert_eq!(collapse_noise_matches(&ops), ops);
}

/// Verifies that `lcs_ops` chunks sequence alignment across multiple `MAX_LCS` windows,
/// replaying operations to prove exact reconstruction and asserting specific edit indices.
#[test]
fn lcs_ops_chunks_across_multiple_windows() {
    // Two sequences of 9,000 elements (spanning three 4,000-element MAX_LCS windows).
    // Element at 50 moves to 8,500. Substitutions at 0 and 8,999 zero the outer prefix/suffix.
    let total = 9000;
    let mut a: Vec<usize> = (0..total).collect();
    let mut b = a.clone();
    a[0] = 99999;
    b[0] = 88888;
    a[total - 1] = 77777;
    b[total - 1] = 66666;
    let moved = a[50];
    b.remove(50);
    b.insert(8500, moved);

    let mut budget = u64::MAX;
    let ops = lcs_ops(&a, &b, &mut budget);

    // Replay ops against `a` and `b` to verify exact sequence reconstruction and order.
    let mut ia = 0;
    let mut ib = 0;
    let mut dels_seen = Vec::new();
    let mut inss_seen = Vec::new();
    let mut reconstructed = Vec::new();

    for op in &ops {
        match op {
            Op::Same => {
                assert_eq!(a.get(ia), b.get(ib), "Same op must match elements at ia={ia}, ib={ib}");
                if let Some(&val) = a.get(ia) {
                    reconstructed.push(val);
                }
                ia += 1;
                ib += 1;
            }
            Op::Del => {
                if let Some(&val) = a.get(ia) {
                    dels_seen.push((ia, val));
                }
                ia += 1;
            }
            Op::Ins => {
                if let Some(&val) = b.get(ib) {
                    inss_seen.push((ib, val));
                    reconstructed.push(val);
                }
                ib += 1;
            }
        }
    }

    assert_eq!(ia, a.len());
    assert_eq!(ib, b.len());
    assert_eq!(reconstructed, b);
    // Truth: 2 substitutions (indices 0 and 8999), 1 deletion at 50, 1 insertion at 8500.
    assert_eq!(dels_seen, vec![(0, 99999), (50, 50), (8999, 77777)]);
    assert_eq!(inss_seen, vec![(0, 88888), (8500, 50), (8999, 66666)]);
}

/// Verifies that `lcs_ops` forces successive full 4,000-element windows without
/// intermediate prefix trimming collapsing them, asserting exact budget exhaustion.
#[test]
fn lcs_ops_forces_successive_full_windows_without_intermediate_prefix_trim() {
    // Force successive full 4,000-element windows without intermediate prefix trimming
    // collapsing the middle into fewer tables.
    // Length: 9,000 elements across 3 windows (4,000 + 4,000 + 1,000).
    // Boundary substitutions at indices 0, 4000, 8000, and 8999 guarantee rem_a[0] != rem_b[0]
    // at the beginning of each window, forcing intermediate prefix trim to find p == 0 so
    // all three full DP tables must execute.
    let total = 9000;
    let mut a: Vec<usize> = (0..total).collect();
    let mut b = a.clone();
    a[0] = 11111;
    b[0] = 22222;
    a[4000] = 33333;
    b[4000] = 44444;
    a[8000] = 55555;
    b[8000] = 66666;
    a[total - 1] = 77777;
    b[total - 1] = 88888;

    // Budget for 3 full windows:
    // Window 1: 4,000 * 4,000 = 16,000,000 cells
    // Window 2: 4,000 * 4,000 = 16,000,000 cells
    // Window 3: 1,000 * 1,000 = 1,000,000 cells
    // Total cells = 33,000,000.
    let mut budget = 33_000_000u64;
    let ops = lcs_ops(&a, &b, &mut budget);

    // Exact budget is fully exhausted (budget == 0), proving all 3 full DP tables were built.
    assert_eq!(budget, 0, "all 3 successive windows must execute their DP tables without collapsing");

    let mut ia = 0;
    let mut ib = 0;
    let mut reconstructed = Vec::new();
    let mut dels_seen = Vec::new();
    let mut inss_seen = Vec::new();

    for op in &ops {
        match op {
            Op::Same => {
                assert_eq!(a.get(ia), b.get(ib));
                if let Some(&val) = a.get(ia) {
                    reconstructed.push(val);
                }
                ia += 1;
                ib += 1;
            }
            Op::Del => {
                if let Some(&val) = a.get(ia) {
                    dels_seen.push((ia, val));
                }
                ia += 1;
            }
            Op::Ins => {
                if let Some(&val) = b.get(ib) {
                    inss_seen.push((ib, val));
                    reconstructed.push(val);
                }
                ib += 1;
            }
        }
    }

    assert_eq!(ia, a.len());
    assert_eq!(ib, b.len());
    assert_eq!(reconstructed, b);
    assert_eq!(dels_seen, vec![(0, 11111), (4000, 33333), (8000, 55555), (8999, 77777)]);
    assert_eq!(inss_seen, vec![(0, 22222), (4000, 44444), (8000, 66666), (8999, 88888)]);

    // Also verify completely disjoint sequences across multiple windows with zero common items.
    // Window 1: 4,000 * 4,000 = 16,000,000 cells (deletes 4,000 of a_diff)
    // Window 2: 4,000 * 4,000 = 16,000,000 cells (deletes next 4,000 of a_diff)
    // Window 3: 1,000 of a_diff * 4,000 of b_diff = 4,000,000 cells
    // Total cells = 36,000,000.
    let a_diff: Vec<usize> = (0..9000).collect();
    let b_diff: Vec<usize> = (10_000..19_000).collect();
    let mut budget_diff = 36_000_000u64;
    let ops_diff = lcs_ops(&a_diff, &b_diff, &mut budget_diff);
    assert_eq!(budget_diff, 0, "all 3 windows in disjoint comparison must exhaust exact 36,000,000 budget");
    assert_eq!(ops_diff.iter().filter(|o| **o == Op::Del).count(), 9000);
    assert_eq!(ops_diff.iter().filter(|o| **o == Op::Ins).count(), 9000);
    assert_eq!(ops_diff.iter().filter(|o| **o == Op::Same).count(), 0);
}

/// Tests `lcs_ops` budget behavior across edge cases: zero initial budget, exact-fit allocation,
/// one-short exhaustion, and multi-window exhaustion after the first chunk.
#[test]
fn lcs_ops_exhausted_budget_falls_back_whole() {
    // 1. Budget 0 before any table: middle degrades whole, budget remains 0
    let a = vec![1, 2, 3, 4, 5];
    let b = vec![1, 8, 9, 5];
    let mut budget = 0;
    let ops = lcs_ops(&a, &b, &mut budget);
    assert_eq!(ops, vec![Op::Same, Op::Del, Op::Del, Op::Del, Op::Ins, Op::Ins, Op::Same]);
    assert_eq!(budget, 0, "budget must remain 0");

    // 2. Exact-fit: cells == budget
    // Middle has 3 elements in a (2, 3, 4) and 2 in b (8, 9) -> 3 * 2 = 6 cells.
    let mut budget_exact = 6;
    let ops_exact = lcs_ops(&a, &b, &mut budget_exact);
    assert_eq!(budget_exact, 0, "budget exactly exhausted to 0");
    assert_eq!(ops_exact, vec![Op::Same, Op::Del, Op::Del, Op::Del, Op::Ins, Op::Ins, Op::Same]);

    // Exact-fit with shared elements in middle
    let a_mid = vec![1, 2, 3, 5];
    let b_mid = vec![1, 2, 9, 5];
    // Middle is (3) vs (9): 1 * 1 = 1 cell
    let mut budget_mid = 1;
    let ops_mid = lcs_ops(&a_mid, &b_mid, &mut budget_mid);
    assert_eq!(budget_mid, 0);
    assert_eq!(ops_mid, vec![Op::Same, Op::Same, Op::Del, Op::Ins, Op::Same]);

    // 3. One-short: budget == cells - 1
    let mut budget_short = 5;
    let ops_short = lcs_ops(&a, &b, &mut budget_short);
    assert_eq!(budget_short, 5, "one-short budget must not be charged");
    assert_eq!(ops_short, vec![Op::Same, Op::Del, Op::Del, Op::Del, Op::Ins, Op::Ins, Op::Same]);

    // 4. Multi-window: Exhaustion after the first window
    // Two windows: window 1 has 4,000 elements (16,000,000 cells), window 2 has 500 elements (250,000 cells).
    let mut a_multi: Vec<usize> = (0..4500).collect();
    let mut b_multi = a_multi.clone();
    a_multi[0] = 99999;
    b_multi[0] = 88888;
    a_multi[4000] = 77777;
    b_multi[4000] = 66666;
    a_multi[4499] = 55555;
    b_multi[4499] = 44444;

    // Case 4A: budget fits window 1 exactly (16,000,000), exhausts for window 2
    let mut budget_w1_only = 16_000_000u64;
    let ops_w1_only = lcs_ops(&a_multi, &b_multi, &mut budget_w1_only);
    assert_eq!(budget_w1_only, 0, "budget spent on window 1, 0 remaining for window 2");
    // Window 1 aligned via DP table, window 2 fell back to 500 Dels and 500 Inss
    let tail_dels = ops_w1_only.iter().rev().skip(500).take(500).filter(|o| **o == Op::Del).count();
    let tail_inss = ops_w1_only.iter().rev().take(500).filter(|o| **o == Op::Ins).count();
    assert_eq!(tail_dels, 500);
    assert_eq!(tail_inss, 500);

    // Case 4B: budget fits both windows exactly: 16,250,000
    let mut budget_both = 16_250_000u64;
    let ops_both = lcs_ops(&a_multi, &b_multi, &mut budget_both);
    assert_eq!(budget_both, 0, "both windows charged exactly to 0");
    assert_eq!(ops_both.iter().filter(|o| **o == Op::Del).count(), 3);
    assert_eq!(ops_both.iter().filter(|o| **o == Op::Ins).count(), 3);

    // Case 4C: one short on window 2: 16_249_999
    let mut budget_both_short = 16_249_999u64;
    let _ = lcs_ops(&a_multi, &b_multi, &mut budget_both_short);
    assert_eq!(budget_both_short, 249_999, "remaining budget must reflect window 1 spent and window 2 unspent");
}

/// Tests boundary conditions for `lcs_ops`: empty slices, one-sided empty, exact `MAX_LCS`,
/// `MAX_LCS + 1`, `2 * MAX_LCS`, and prefix-trim loop break paths.
#[test]
fn lcs_ops_boundary_cases_and_break_paths() {
    // 1. Empty sequences
    let mut b = u64::MAX;
    assert_eq!(lcs_ops::<i32>(&[], &[], &mut b), Vec::<Op>::new());

    // 2. One-sided empty
    let items = [1, 2, 3];
    assert_eq!(lcs_ops(&[], &items, &mut b), vec![Op::Ins, Op::Ins, Op::Ins]);
    assert_eq!(lcs_ops(&items, &[], &mut b), vec![Op::Del, Op::Del, Op::Del]);

    // 3. Exact MAX_LCS (4,000)
    let len_max = 4000;
    let mut a_max: Vec<usize> = (0..len_max).collect();
    let mut b_max = a_max.clone();
    a_max[0] = 99999;
    b_max[0] = 88888;
    a_max[len_max - 1] = 77777;
    b_max[len_max - 1] = 66666;
    let mut b_budget = u64::MAX;
    let ops_max = lcs_ops(&a_max, &b_max, &mut b_budget);
    assert_eq!(ops_max.len(), len_max + 2);
    assert_eq!(ops_max.iter().filter(|o| **o == Op::Same).count(), len_max - 2);

    // 4. Exact MAX_LCS + 1 (4,001)
    let len_plus1 = 4001;
    let mut a_p1: Vec<usize> = (0..len_plus1).collect();
    let mut b_p1 = a_p1.clone();
    a_p1[0] = 99999;
    b_p1[0] = 88888;
    a_p1[len_plus1 - 1] = 77777;
    b_p1[len_plus1 - 1] = 66666;
    let mut b_budget2 = u64::MAX;
    let ops_p1 = lcs_ops(&a_p1, &b_p1, &mut b_budget2);
    assert_eq!(ops_p1.len(), len_plus1 + 2);
    assert_eq!(ops_p1.iter().filter(|o| **o == Op::Same).count(), len_plus1 - 2);

    // 5. Exact 2 * MAX_LCS (8,000)
    let len_2m = 8000;
    let mut a_2m: Vec<usize> = (0..len_2m).collect();
    let mut b_2m = a_2m.clone();
    a_2m[0] = 11111;
    b_2m[0] = 22222;
    a_2m[4000] = 33333;
    b_2m[4000] = 44444;
    a_2m[len_2m - 1] = 55555;
    b_2m[len_2m - 1] = 66666;
    let mut b_budget3 = u64::MAX;
    let ops_2m = lcs_ops(&a_2m, &b_2m, &mut b_budget3);
    assert_eq!(ops_2m.iter().filter(|o| **o == Op::Del).count(), 3);
    assert_eq!(ops_2m.iter().filter(|o| **o == Op::Ins).count(), 3);
    assert_eq!(ops_2m.iter().filter(|o| **o == Op::Same).count(), len_2m - 3);

    // 6. Prefix-trim break paths inside the while loop:
    // Case 6A: rem_a becomes empty after matching p elements
    let mut a_break_a: Vec<usize> = (0..4005).collect();
    let mut b_break_a: Vec<usize> = (0..4008).collect();
    a_break_a[0] = 99999;
    b_break_a[0] = 88888;
    let mut b_break1 = u64::MAX;
    let ops_break_a = lcs_ops(&a_break_a, &b_break_a, &mut b_break1);
    assert_eq!(ops_break_a.iter().filter(|o| **o == Op::Del).count(), 1);
    assert_eq!(ops_break_a.iter().filter(|o| **o == Op::Ins).count(), 4);

    // Case 6B: rem_b becomes empty after matching p elements
    let mut a_break_b: Vec<usize> = (0..4008).collect();
    let mut b_break_b: Vec<usize> = (0..4005).collect();
    a_break_b[0] = 99999;
    b_break_b[0] = 88888;
    let mut b_break2 = u64::MAX;
    let ops_break_b = lcs_ops(&a_break_b, &b_break_b, &mut b_break2);
    assert_eq!(ops_break_b.iter().filter(|o| **o == Op::Del).count(), 4);
    assert_eq!(ops_break_b.iter().filter(|o| **o == Op::Ins).count(), 1);

    // Case 6C: both become empty simultaneously after matching p elements
    let mut a_break_both: Vec<usize> = (0..4005).collect();
    let mut b_break_both: Vec<usize> = (0..4005).collect();
    a_break_both[0] = 99999;
    b_break_both[0] = 88888;
    let mut b_break3 = u64::MAX;
    let ops_break_both = lcs_ops(&a_break_both, &b_break_both, &mut b_break3);
    assert_eq!(ops_break_both.iter().filter(|o| **o == Op::Del).count(), 1);
    assert_eq!(ops_break_both.iter().filter(|o| **o == Op::Ins).count(), 1);
    assert_eq!(ops_break_both.iter().filter(|o| **o == Op::Same).count(), 4004);
}

#[test]
fn compare_at_word_level_still_matches_a_whole_unchanged_word() {
    // `collapse_noise_matches` only runs for character-level compares (wired up in
    // `word_diff`): a single matched *word* between two edits is a real, meaningful match
    // (unlike a single matched character), and must never be folded into a replacement.
    let mut s = Session::new(Document::from_text("the cat sat"));
    s.run("review.compare", &json!({"text": "a cat ran"})).unwrap();
    let p = s.doc.body[0].as_para().unwrap();
    assert!(
        p.run_ranges().any(|(r, c)| c.del.is_none() && c.ins.is_none() && p.text[r].trim() == "cat"),
        "the unchanged word must survive as plain text"
    );
}

#[test]
fn compare_character_level_surfaces_fallback_on_long_paragraphs() {
    // Under MAX_CHAR_DIFF (2,000 characters), character-level diff engages normally:
    // sub-word fragment is marked, characterFallback is 0, and notHonoured does not contain "level".
    let original_short = "The quick brown fox jumps over the lazy dog. ".repeat(10);
    let revised_short = original_short.replacen("jumps", "jumped", 1);
    assert!(original_short.chars().count() < 2000);
    let mut s = Session::new(Document::from_text(&original_short));
    let r = s.run("review.compare", &json!({"text": revised_short, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(0));
    let not_honoured = r["notHonoured"].as_array().expect("notHonoured array");
    assert!(!not_honoured.iter().any(|v| v == "level"), "level should be honoured for short paragraphs");
    let p = s.doc.body[0].as_para().expect("body paragraph");
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    let inserted: String = p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "s", "character level marks only the sub-word suffix for short paragraphs");
    assert_eq!(inserted, "ed", "character level marks only the sub-word suffix for short paragraphs");

    // Above MAX_CHAR_DIFF (2,000 characters), character-level diff falls back to word-level diff.
    // The fallback is surfaced in result metadata: characterFallback is incremented and
    // notHonoured reports "level" rather than silently degrading without signal.
    // In the output document, the fallback marks the whole word rather than sub-word fragments.
    let original_long = "The quick brown fox jumps over the lazy dog. ".repeat(50);
    let revised_long = original_long.replacen("jumps", "jumped", 1);
    assert!(original_long.chars().count() > 2000);
    let mut s = Session::new(Document::from_text(&original_long));
    let r = s.run("review.compare", &json!({"text": revised_long, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(1));
    let not_honoured = r["notHonoured"].as_array().expect("notHonoured array");
    assert!(not_honoured.iter().any(|v| v == "level"), "level should be listed in notHonoured when fallback occurs");
    let p = s.doc.body[0].as_para().expect("body paragraph");
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    let inserted: String = p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "jumps ", "long paragraph fallback marks the whole word");
    assert_eq!(inserted, "jumped ", "long paragraph fallback marks the whole word");
}

#[test]
fn compare_character_level_exact_boundaries_at_limit() {
    let prefix = "The quick brown fox jumps over the lazy dog. ".repeat(44); // 1980 chars

    // Exactly MAX_CHAR_DIFF (2000) characters: character-level diff engages without fallback.
    let original_2000 = format!("{prefix}1234567890123456789x");
    let revised_2000 = format!("{prefix}1234567890123456789y");
    assert_eq!(original_2000.chars().count(), 2000);
    assert_eq!(revised_2000.chars().count(), 2000);
    let mut s = Session::new(Document::from_text(&original_2000));
    let r = s.run("review.compare", &json!({"text": revised_2000, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(0));
    let not_honoured = r["notHonoured"].as_array().expect("notHonoured array");
    assert!(!not_honoured.iter().any(|v| v == "level"), "2000 chars should not fall back");
    let p = s.doc.body[0].as_para().expect("body paragraph");
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    let inserted: String = p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "x", "character level marks single changed character at exactly 2000 chars");
    assert_eq!(inserted, "y", "character level marks single changed character at exactly 2000 chars");

    // Exactly 2001 characters (MAX_CHAR_DIFF + 1): triggers fallback to word-level diff.
    let original_2001 = format!("{prefix}12345678901234567890x");
    let revised_2001 = format!("{prefix}12345678901234567890y");
    assert_eq!(original_2001.chars().count(), 2001);
    assert_eq!(revised_2001.chars().count(), 2001);
    let mut s = Session::new(Document::from_text(&original_2001));
    let r = s.run("review.compare", &json!({"text": revised_2001, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(1));
    let not_honoured = r["notHonoured"].as_array().expect("notHonoured array");
    assert!(not_honoured.iter().any(|v| v == "level"), "2001 chars must trigger fallback");
    let p = s.doc.body[0].as_para().expect("body paragraph");
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    let inserted: String = p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "12345678901234567890x", "fallback marks whole word at 2001 chars");
    assert_eq!(inserted, "12345678901234567890y", "fallback marks whole word at 2001 chars");
}

#[test]
fn compare_character_level_multiple_paragraphs_and_asymmetric_lengths() {
    let short_a = "Short original text here.";
    let short_b = "Short revised text here.";
    let long_a = "The quick brown fox jumps over the lazy dog. ".repeat(50);
    let long_b = long_a.replacen("jumps", "jumped", 1);
    let long_c = "Another long paragraph that exceeds two thousand chars. ".repeat(40);
    let long_d = long_c.replacen("Another", "Different", 1);

    // Document with 1 short modified paragraph and 1 long modified paragraph: fallback count is 1.
    let doc_mixed_a = format!("{short_a}\n{long_a}");
    let doc_mixed_b = format!("{short_b}\n{long_b}");
    let mut s = Session::new(Document::from_text(&doc_mixed_a));
    let r = s.run("review.compare", &json!({"text": doc_mixed_b, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(1));

    // Document with 2 long modified paragraphs: fallback count is 2.
    let doc_2long_a = format!("{long_a}\n{long_c}");
    let doc_2long_b = format!("{long_b}\n{long_d}");
    let mut s = Session::new(Document::from_text(&doc_2long_a));
    let r = s.run("review.compare", &json!({"text": doc_2long_b, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(2));

    // Asymmetric lengths: original short, revised long (> 2000 chars) -> fallback count is 1.
    let mut s = Session::new(Document::from_text(short_a));
    let r = s.run("review.compare", &json!({"text": long_b, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(1));

    // Asymmetric lengths: original long (> 2000 chars), revised short -> fallback count is 1.
    let mut s = Session::new(Document::from_text(&long_a));
    let r = s.run("review.compare", &json!({"text": short_b, "level": "character"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(1));
}

#[test]
fn compare_word_level_default_and_explicit_never_flag_fallback() {
    let original_long = "The quick brown fox jumps over the lazy dog. ".repeat(50);
    let revised_long = original_long.replacen("jumps", "jumped", 1);
    assert!(original_long.chars().count() > 2000);

    // Explicit "level": "word" on long paragraph: characterFallback is 0 and "level" not in notHonoured.
    let mut s = Session::new(Document::from_text(&original_long));
    let r = s.run("review.compare", &json!({"text": revised_long, "level": "word"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(0));
    let not_honoured = r["notHonoured"].as_array().expect("notHonoured array");
    assert!(!not_honoured.iter().any(|v| v == "level"));
    let p = s.doc.body[0].as_para().expect("body paragraph");
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    let inserted: String = p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "jumps ");
    assert_eq!(inserted, "jumped ");

    // Default (no "level" param provided): behaves as word level, characterFallback is 0 and "level" not in notHonoured.
    let mut s = Session::new(Document::from_text(&original_long));
    let r = s.run("review.compare", &json!({"text": revised_long})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(0));
    let not_honoured = r["notHonoured"].as_array().expect("notHonoured array");
    assert!(!not_honoured.iter().any(|v| v == "level"));
    let p = s.doc.body[0].as_para().expect("body paragraph");
    let deleted: String = p.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    let inserted: String = p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect();
    assert_eq!(deleted, "jumps ");
    assert_eq!(inserted, "jumped ");
}

#[test]
fn compare_keeps_text_boxes_of_the_original() {
    // Text boxes are anchored in body paragraphs: one after changed text, one alone in an
    // otherwise empty paragraph, one after text the revised document keeps. Their anchors must
    // survive the compare (marked deleted, since the revised text has no boxes), so no text is lost.
    for show_in in ["original", "revised", "new"] {
        let mut s = Session::new(Document::from_text("Body one.\n\nKeep."));
        let mut boxes = Vec::new();
        for (para, off, text) in [(0usize, "Body one.".len(), "Alpha boxword gamma."), (1, 0, "Vml onlyword here."), (2, "Keep.".len(), "Kept box.")]
        {
            s.run("caret.set", &json!({"pos": Pos::body(para, off)})).unwrap();
            let id = s.run("insert.textBox", &json!({"text": text})).unwrap()["story"].as_u64().unwrap() as u32;
            boxes.push((id, text));
        }
        s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
        s.run("review.compare", &json!({"text": "Totally new first.\nSecond new line.\nKeep.", "showIn": show_in})).unwrap();
        for (id, text) in &boxes {
            let anchor = s.doc.text_box_anchor(*id).unwrap_or_else(|| panic!("{show_in}: the box \"{text}\" lost its anchor"));
            assert_eq!(s.doc.plain_text(StoryRef::Part(*id)), *text);
            let p = s.doc.para(anchor.story, &anchor.path).unwrap();
            assert!(
                p.props_of_char(anchor.off - wordcraft_doc::para::OBJ.len_utf8()).del.is_some(),
                "{show_in}: the box \"{text}\" is not marked deleted"
            );
        }
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Body one.\n\nKeep.");
        for (id, text) in &boxes {
            assert!(s.doc.text_box_anchor(*id).is_some(), "{show_in}: rejecting lost the box \"{text}\"");
            assert_eq!(s.doc.plain_text(StoryRef::Part(*id)), *text);
        }
    }
}

struct TempTestDir(std::path::PathBuf);

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// #6086: When base and revised have an embedded image at identical size and extents,
/// but the media bytes were replaced, Compare must emit a tracked deletion of the base
/// image and tracked insertion of the revised image, and keep both media parts in the
/// result package.
#[test]
fn compare_detects_replaced_image_bytes_with_unchanged_extents() {
    let tmp = TempTestDir::new("wc-compare-img-replace");
    let make_doc = |bytes: Vec<u8>| -> Document {
        let mut d = Document::new();
        let key = d.add_media(bytes, "png");
        let mut p = Paragraph::new();
        let img = InlineObject::Image {
            media: key,
            w: 120.0,
            h: 80.0,
            alt: "photo".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(0, img, &CharProps::default()).unwrap();
        d.body = vec![Arc::new(Block::Para(p))];
        d
    };
    let base_png = vec![0x89, b'P', b'N', b'G', 1, 1, 1, 1];
    let rev_png = vec![0x89, b'P', b'N', b'G', 2, 2, 2, 2];
    let base_doc = make_doc(base_png.clone());
    let rev_doc = make_doc(rev_png.clone());

    let path = tmp.path("revised.docx");
    crate::io::save_path(&path, &rev_doc).unwrap();

    let mut s = Session::new(base_doc);
    let r = s.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": "new"})).unwrap();

    assert!(r["changes"].as_u64().unwrap() >= 1, "an image byte change must be detected as a change");
    let p = s.doc.body[0].as_para().expect("body has paragraph");
    assert_eq!(p.objects.len(), 2, "paragraph must have both deleted and inserted images");
    let objs: Vec<(usize, &InlineObject)> = p.objects_with_offsets().collect();
    assert_eq!(objs.len(), 2, "paragraph must have two objects with offsets");
    let (off_del, del_img) = objs[0];
    let (off_ins, ins_img) = objs[1];
    let (InlineObject::Image { media: m_del, .. }, InlineObject::Image { media: m_ins, .. }) = (del_img, ins_img) else {
        panic!("both objects must be images");
    };
    assert_ne!(m_del, m_ins, "deleted and inserted images must have distinct media keys");
    assert!(p.props_of_char(off_del).del.is_some(), "base image must have del revision mark");
    assert!(p.props_of_char(off_ins).ins.is_some(), "revised image must have ins revision mark");
    assert_eq!(s.doc.media.get(m_del).map(|b| &**b), Some(&base_png));
    assert_eq!(s.doc.media.get(m_ins).map(|b| &**b), Some(&rev_png));

    // And saving to DOCX and reading back preserves both media files in the package.
    let out_path = tmp.path("out.docx");
    crate::io::save_path(&out_path, &s.doc).unwrap();
    let back = crate::io::open_path(&out_path).unwrap();
    assert!(back.media.values().any(|b| **b == base_png), "result package must contain base image bytes");
    assert!(back.media.values().any(|b| **b == rev_png), "result package must contain revised image bytes");

    // Identical image bytes at identical size: no changes emitted.
    let base_doc_same = make_doc(base_png.clone());
    let same_path = tmp.path("same.docx");
    crate::io::save_path(&same_path, &make_doc(base_png.clone())).unwrap();
    let mut s_same = Session::new(base_doc_same);
    let r_same = s_same.run("review.compare", &json!({"path": same_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_same["changes"], 0, "comparing identical image bytes must emit no changes");

    // Extensionless media in revised document adopts with .bin extension fallback and preserves payload.
    let extless_bytes = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4];
    let mut rev_doc_extless = Document::new();
    rev_doc_extless.media.insert("rawimage".into(), Arc::new(extless_bytes.clone()));
    let mut p_extless = Paragraph::new();
    p_extless
        .insert_object(
            0,
            InlineObject::Image {
                media: "rawimage".into(),
                w: 120.0,
                h: 80.0,
                alt: "photo".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
    rev_doc_extless.body = vec![Arc::new(Block::Para(p_extless))];
    let extless_path = tmp.path("extless.json");
    crate::io::save_path(&extless_path, &rev_doc_extless).unwrap();
    let mut s_extless = Session::new(make_doc(base_png));
    let _ = s_extless.run("review.compare", &json!({"path": extless_path.to_string_lossy(), "showIn": "new"})).unwrap();
    let bin_entry = s_extless.doc.media.iter().find(|(k, _)| k.ends_with(".bin"));
    assert!(bin_entry.is_some(), "extensionless media falls back to bin extension");
    assert_eq!(bin_entry.map(|(_, b)| &***b), Some(&extless_bytes[..]));

    // Media inside deeply nested groups is remapped iteratively without recursion limits.
    let mut deep_obj = InlineObject::Image {
        media: "deep_img.png".into(),
        w: 50.0,
        h: 50.0,
        alt: "".into(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    for _ in 0..20 {
        deep_obj = InlineObject::Group {
            w: 50.0,
            h: 50.0,
            float: Default::default(),
            ch_w: 50.0,
            ch_h: 50.0,
            children: vec![wordcraft_doc::para::GroupChild { x: 0.0, y: 0.0, obj: deep_obj }],
            canvas: None,
        };
    }
    let mut map: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    map.insert("deep_img.png".into(), "image99.png".into());
    super::compare::remap_object_media(&mut deep_obj, &mut |k| map.get(k).cloned());
    let mut cur = &deep_obj;
    while let InlineObject::Group { children, .. } = cur {
        cur = &children[0].obj;
    }
    if let InlineObject::Image { media, .. } = cur {
        assert_eq!(media, "image99.png", "media inside 20-level group must be remapped");
    } else {
        panic!("innermost object must be Image");
    }
}

/// #6086: When an image replacement in a same-text paragraph triggers `word_diff`, matched text,
/// paragraph mark, and paragraph formatting changes must also record `fmt_change` revisions when
/// `formatting` is enabled so Reject All restores both the original formatting and the original
/// image, while Accept All keeps the revised formatting and revised image.
#[test]
fn compare_replaced_image_in_paragraph_tracks_matched_formatting_for_reject() {
    let tmp = TempTestDir::new("wc-compare-img-para-fmt");
    let base_png = vec![0x89, b'P', b'N', b'G', 7, 7, 7, 7];
    let rev_png = vec![0x89, b'P', b'N', b'G', 8, 8, 8, 8];

    let make_para_doc = |bytes: Vec<u8>, bold: Option<bool>, align: Option<wordcraft_doc::props::Align>, mark_italic: Option<bool>| -> Document {
        let mut d = Document::new();
        let key = d.add_media(bytes, "png");
        let mut p = Paragraph::with_text("Logo", CharProps { bold, ..Default::default() });
        p.props.align = align;
        p.mark = CharProps { italic: mark_italic, ..Default::default() };
        let at = p.len();
        p.insert_object(
            at,
            InlineObject::Image {
                media: key,
                w: 120.0,
                h: 80.0,
                alt: "logo".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        d.body = vec![Arc::new(Block::Para(p))];
        d
    };

    let base_doc = make_para_doc(base_png.clone(), None, None, None);
    let rev_doc = make_para_doc(rev_png.clone(), Some(true), Some(wordcraft_doc::props::Align::Center), Some(true));
    let rev_path = tmp.path("rev.docx");
    crate::io::save_path(&rev_path, &rev_doc).unwrap();

    let mut s = Session::new(base_doc.clone());
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r["changes"], 1);

    let p = s.doc.body[0].as_para().expect("compared paragraph");
    assert_eq!(p.props_of_char(0).bold, Some(true), "matched text carries revised bold");
    assert!(p.props_of_char(0).fmt_change.is_some(), "matched text carries formatting revision");
    assert_eq!(p.props.align, Some(wordcraft_doc::props::Align::Center));
    assert!(p.props.fmt_change.is_some(), "paragraph properties carry formatting revision");
    assert_eq!(p.mark.italic, Some(true));
    assert!(p.mark.fmt_change.is_some(), "paragraph mark carries formatting revision");
    let objs: Vec<(usize, &InlineObject)> = p.objects_with_offsets().collect();
    assert_eq!(objs.len(), 2);
    assert!(p.props_of_char(objs[0].0).del.is_some());
    assert!(p.props_of_char(objs[1].0).ins.is_some());

    // Round-trip through DOCX before resolving both ways.
    let cmp_path = tmp.path("compared.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();

    let mut accepted = Session::new(reopened.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let p_acc = accepted.doc.body[0].as_para().unwrap();
    assert_eq!(p_acc.props_of_char(0).bold, Some(true));
    assert!(p_acc.props_of_char(0).fmt_change.is_none());
    assert_eq!(p_acc.props.align, Some(wordcraft_doc::props::Align::Center));
    assert_eq!(p_acc.mark.italic, Some(true));
    let objs_acc: Vec<(usize, &InlineObject)> = p_acc.objects_with_offsets().collect();
    assert_eq!(objs_acc.len(), 1);
    let InlineObject::Image { media: m_acc, .. } = objs_acc[0].1 else { panic!("expected image") };
    assert_eq!(accepted.doc.media.get(m_acc).map(|b| &**b), Some(&rev_png));

    let mut rejected = Session::new(reopened);
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let p_rej = rejected.doc.body[0].as_para().unwrap();
    assert_ne!(p_rej.props_of_char(0).bold, Some(true), "Reject All must restore original non-bold text");
    assert!(p_rej.props_of_char(0).fmt_change.is_none());
    assert_eq!(p_rej.props.align, None, "Reject All must restore original paragraph alignment");
    assert_ne!(p_rej.mark.italic, Some(true), "Reject All must restore original paragraph mark");
    let objs_rej: Vec<(usize, &InlineObject)> = p_rej.objects_with_offsets().collect();
    assert_eq!(objs_rej.len(), 1);
    let InlineObject::Image { media: m_rej, .. } = objs_rej[0].1 else { panic!("expected image") };
    assert_eq!(rejected.doc.media.get(m_rej).map(|b| &**b), Some(&base_png), "Reject All must restore original image");

    // With formatting disabled, image del/ins marks remain while formatting revisions are omitted.
    let mut s_no_fmt = Session::new(base_doc);
    let r_no_fmt = s_no_fmt.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new", "formatting": false})).unwrap();
    assert_eq!(r_no_fmt["changes"], 1);
    let p_nf = s_no_fmt.doc.body[0].as_para().unwrap();
    assert!(p_nf.props_of_char(0).fmt_change.is_none());
    assert!(p_nf.props.fmt_change.is_none());
    assert!(p_nf.mark.fmt_change.is_none());
    let objs_nf: Vec<(usize, &InlineObject)> = p_nf.objects_with_offsets().collect();
    assert_eq!(objs_nf.len(), 2);
    assert!(p_nf.props_of_char(objs_nf[0].0).del.is_some());
    assert!(p_nf.props_of_char(objs_nf[1].0).ins.is_some());
}

/// #6086: Replaced image bytes inside a table whose text is unchanged must be tracked in the
/// cell paragraph (not silently applied unmarked), survive DOCX save/reopen, and resolve to the
/// revised or original image under Accept All and Reject All.
#[test]
fn compare_detects_replaced_image_bytes_inside_unchanged_text_table() {
    let tmp = TempTestDir::new("wc-compare-tbl-img-replace");
    let make_table_doc = |bytes: Vec<u8>| -> Document {
        let mut d = Document::new();
        let key = d.add_media(bytes, "png");
        let mut p = Paragraph::with_text("Logo", CharProps::default());
        let at = p.len();
        p.insert_object(
            at,
            InlineObject::Image {
                media: key,
                w: 120.0,
                h: 80.0,
                alt: "logo".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        let mut t = wordcraft_doc::table::Table::new(1, 1, 200.0);
        t.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(p))];
        d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::new()))];
        d
    };

    fn cell_para(doc: &Document) -> &Paragraph {
        let t = doc.body[0].as_table().expect("body holds 1x1 table");
        assert_eq!(doc.body.iter().filter(|b| b.as_table().is_some()).count(), 1, "body keeps one table");
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0].cells.len(), 1);
        t.rows[0].cells[0].blocks[0].as_para().expect("cell holds paragraph")
    }

    let base_png = vec![0x89, b'P', b'N', b'G', 10, 20, 30, 40];
    let rev_png = vec![0x89, b'P', b'N', b'G', 50, 60, 70, 80];
    let orphan_hdr_png = vec![0x89, b'P', b'N', b'G', 99, 98, 97, 96];

    let base_doc = make_table_doc(base_png.clone());
    let mut rev_doc = make_table_doc(rev_png.clone());
    // Attach an uncompared header part referencing media that nothing in the body uses.
    let hdr_key = rev_doc.add_media(orphan_hdr_png.clone(), "png");
    let mut hdr_para = Paragraph::new();
    hdr_para
        .insert_object(
            0,
            InlineObject::Image {
                media: hdr_key,
                w: 40.0,
                h: 40.0,
                alt: "hdr".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
    let hdr_part = rev_doc.add_part(wordcraft_doc::PartKind::Header, vec![Arc::new(Block::Para(hdr_para))]);
    rev_doc.last_section.headers.default = Some(hdr_part);

    let rev_path = tmp.path("tbl-rev.docx");
    crate::io::save_path(&rev_path, &rev_doc).unwrap();

    let mut s = Session::new(base_doc);
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "showIn": "new"})).unwrap();

    assert_eq!(r["changes"], 1, "replaced image inside unchanged-text table must count as 1 change");
    assert!(
        !s.doc.media.values().any(|b| **b == orphan_hdr_png),
        "unreferenced media from uncompared revised header parts must not stay in result media"
    );

    let check_tracked_cell = |doc: &Document| {
        let p = cell_para(doc);
        assert_eq!(p.plain_text(), "Logo");
        let objs: Vec<(usize, &InlineObject)> = p.objects_with_offsets().collect();
        assert_eq!(objs.len(), 2, "table cell must hold deleted base image and inserted revised image");
        let (off_del, InlineObject::Image { media: m_del, .. }) = objs[0] else { panic!("expected base image") };
        let (off_ins, InlineObject::Image { media: m_ins, .. }) = objs[1] else { panic!("expected revised image") };
        assert_ne!(m_del, m_ins);
        assert!(p.props_of_char(0).del.is_none() && p.props_of_char(0).ins.is_none(), "`Logo` text stays unmarked");
        assert!(p.props_of_char(off_del).del.is_some(), "base table image must carry del mark");
        assert!(p.props_of_char(off_ins).ins.is_some(), "revised table image must carry ins mark");
        assert_eq!(doc.media.get(m_del).map(|b| &**b), Some(&base_png));
        assert_eq!(doc.media.get(m_ins).map(|b| &**b), Some(&rev_png));
    };
    check_tracked_cell(&s.doc);

    // Save compared result to DOCX and reopen: change marks and both payloads survive.
    let cmp_path = tmp.path("tbl-cmp.docx");
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();
    check_tracked_cell(&reopened);

    // Accept All on reopened DOCX -> saves and reopens with only the revised image unmarked.
    let mut accepted = Session::new(reopened.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let acc_path = tmp.path("tbl-acc.docx");
    crate::io::save_path(&acc_path, &accepted.doc).unwrap();
    let acc_back = crate::io::open_path(&acc_path).unwrap();
    let p_acc = cell_para(&acc_back);
    assert_eq!(p_acc.plain_text(), "Logo");
    let objs_acc: Vec<(usize, &InlineObject)> = p_acc.objects_with_offsets().collect();
    assert_eq!(objs_acc.len(), 1, "Accept All must leave one image in the table cell");
    let (off_acc, InlineObject::Image { media: m_acc, .. }) = objs_acc[0] else { panic!("expected image") };
    assert!(p_acc.props_of_char(off_acc).ins.is_none() && p_acc.props_of_char(off_acc).del.is_none());
    assert_eq!(acc_back.media.get(m_acc).map(|b| &**b), Some(&rev_png), "Accept All must keep revised image bytes");

    // Reject All on reopened DOCX -> saves and reopens with only the original image unmarked.
    let mut rejected = Session::new(reopened);
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let rej_path = tmp.path("tbl-rej.docx");
    crate::io::save_path(&rej_path, &rejected.doc).unwrap();
    let rej_back = crate::io::open_path(&rej_path).unwrap();
    let p_rej = cell_para(&rej_back);
    assert_eq!(p_rej.plain_text(), "Logo");
    let objs_rej: Vec<(usize, &InlineObject)> = p_rej.objects_with_offsets().collect();
    assert_eq!(objs_rej.len(), 1, "Reject All must restore one image in the table cell");
    let (off_rej, InlineObject::Image { media: m_rej, .. }) = objs_rej[0] else { panic!("expected image") };
    assert!(p_rej.props_of_char(off_rej).ins.is_none() && p_rej.props_of_char(off_rej).del.is_none());
    assert_eq!(rej_back.media.get(m_rej).map(|b| &**b), Some(&base_png), "Reject All must recover base image bytes");

    // Identical image bytes inside an unchanged-text table: 0 changes and 1 unmarked image.
    let same_tbl_path = tmp.path("tbl-same.docx");
    crate::io::save_path(&same_tbl_path, &make_table_doc(base_png.clone())).unwrap();
    let mut s_same = Session::new(make_table_doc(base_png));
    let r_same = s_same.run("review.compare", &json!({"path": same_tbl_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_same["changes"], 0, "identical table image bytes must emit 0 changes");
    assert_eq!(cell_para(&s_same.doc).objects.len(), 1);
}

/// #6086: Same-text tables up to `MAX_TABLE_DEPTH` recurse cell by cell for replaced media;
/// layout-only matches keep a single table as on `main`, while incompatible layouts or nesting
/// beyond `MAX_TABLE_DEPTH` with replaced media defer structural table changes and report `"tables"`
/// in `notHonoured` without leaving duplicate table shells.
#[test]
fn compare_table_image_replacement_handles_layout_fallbacks_and_max_depth() {
    let tmp = TempTestDir::new("wc-compare-tbl-depth");
    let base_png = vec![0x89, b'P', b'N', b'G', 10, 20, 30, 40];
    let rev_png = vec![0x89, b'P', b'N', b'G', 50, 60, 70, 80];

    let assert_single_table = |doc: &Document, want_rows: usize, want_cols: usize, label: &str| {
        let tables: Vec<&wordcraft_doc::table::Table> = doc.body.iter().filter_map(|b| b.as_table()).collect();
        assert_eq!(tables.len(), 1, "{label}: must keep a single table");
        assert_eq!(tables[0].rows.len(), want_rows, "{label}: row count");
        assert_eq!(tables[0].rows[0].cells.len(), want_cols, "{label}: col count");
    };

    // Reshaped tables (1x2 vs 2x1) with identical joined cell text and replaced image bytes:
    // cannot diff 1-to-1 by cell, so structural table replacement is deferred with a single table
    // and `"tables"` is reported in `notHonoured`.
    let mut base_1x2 = Document::new();
    let k1 = base_1x2.add_media(base_png.clone(), "png");
    let mut p_c0 = Paragraph::with_text("Logo", CharProps::default());
    let at_c0 = p_c0.len();
    p_c0.insert_object(
        at_c0,
        InlineObject::Image {
            media: k1,
            w: 120.0,
            h: 80.0,
            alt: "logo".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    let mut t_1x2 = wordcraft_doc::table::Table::new(1, 2, 200.0);
    t_1x2.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(p_c0))];
    t_1x2.rows[0].cells[1].blocks = vec![Arc::new(Block::Para(Paragraph::with_text("Caption", CharProps::default())))];
    base_1x2.body = vec![Arc::new(Block::Table(t_1x2)), Arc::new(Block::Para(Paragraph::new()))];

    let mut rev_2x1 = Document::new();
    let k2 = rev_2x1.add_media(rev_png.clone(), "png");
    let mut p_r0 = Paragraph::with_text("Logo", CharProps::default());
    let at_r0 = p_r0.len();
    p_r0.insert_object(
        at_r0,
        InlineObject::Image {
            media: k2,
            w: 120.0,
            h: 80.0,
            alt: "logo".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    let mut t_2x1 = wordcraft_doc::table::Table::new(2, 1, 200.0);
    t_2x1.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(p_r0))];
    t_2x1.rows[1].cells[0].blocks = vec![Arc::new(Block::Para(Paragraph::with_text("Caption", CharProps::default())))];
    rev_2x1.body = vec![Arc::new(Block::Table(t_2x1)), Arc::new(Block::Para(Paragraph::new()))];

    let reshaped_path = tmp.path("tbl-reshaped.docx");
    crate::io::save_path(&reshaped_path, &rev_2x1).unwrap();
    let mut s_reshaped = Session::new(base_1x2);
    let r_reshaped = s_reshaped.run("review.compare", &json!({"path": reshaped_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_reshaped["changes"], 0);
    assert!(
        r_reshaped["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"),
        "incompatible reshaped table with replaced media must report `tables` in notHonoured"
    );
    let assert_table_image = |doc: &Document, expected: &[u8], label: &str| {
        let t = doc.body.iter().find_map(|b| b.as_table()).expect("table");
        let p = t.rows[0].cells[0].blocks[0].as_para().expect("cell para");
        let objs: Vec<(usize, &InlineObject)> = p.objects_with_offsets().collect();
        assert_eq!(objs.len(), 1, "{label}: expected single image");
        let InlineObject::Image { media, .. } = objs[0].1 else { panic!("{label}: expected image") };
        assert_eq!(doc.media.get(media).map(|b| b.as_slice()), Some(expected), "{label}: image payload");
    };
    assert_single_table(&s_reshaped.doc, 1, 2, "reshaped table compare");
    assert_table_image(&s_reshaped.doc, &base_png, "reshaped table compare");
    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut s_res = Session::new(s_reshaped.doc.clone());
        s_res.run(cmd, &json!({})).unwrap();
        assert_single_table(&s_res.doc, 1, 2, cmd);
        assert_table_image(&s_res.doc, &base_png, cmd);
    }

    // Equal cell count but changed spans ([1, 2] vs [2, 1]):
    // - with identical image (layout-only match): keeps single table with 0 changes and no fallback flag;
    // - with replaced image: defers structural replacement and reports `tables` in notHonoured.
    let make_span_doc = |spans: [u32; 2], bytes: Vec<u8>| -> Document {
        let mut d = Document::new();
        let k = d.add_media(bytes, "png");
        let mut p = Paragraph::with_text("Logo", CharProps::default());
        let at = p.len();
        p.insert_object(
            at,
            InlineObject::Image {
                media: k,
                w: 120.0,
                h: 80.0,
                alt: "logo".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        let mut t = wordcraft_doc::table::Table::new(1, 3, 300.0);
        t.rows[0].cells.truncate(2);
        t.rows[0].cells[0].props.span = spans[0];
        t.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(p))];
        t.rows[0].cells[1].props.span = spans[1];
        t.rows[0].cells[1].blocks = vec![Arc::new(Block::Para(Paragraph::with_text("Caption", CharProps::default())))];
        d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::new()))];
        d
    };
    let span_same_path = tmp.path("tbl-span-same.docx");
    crate::io::save_path(&span_same_path, &make_span_doc([2, 1], base_png.clone())).unwrap();
    let mut s_span_same = Session::new(make_span_doc([1, 2], base_png.clone()));
    let r_span_same = s_span_same.run("review.compare", &json!({"path": span_same_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_span_same["changes"], 0, "layout-only span match keeps old single-table behavior");
    assert!(!r_span_same["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"));
    assert_single_table(&s_span_same.doc, 1, 2, "layout-only span match");

    let span_diff_path = tmp.path("tbl-span-diff.docx");
    crate::io::save_path(&span_diff_path, &make_span_doc([2, 1], rev_png.clone())).unwrap();
    let mut s_span_diff = Session::new(make_span_doc([1, 2], base_png.clone()));
    let r_span_diff = s_span_diff.run("review.compare", &json!({"path": span_diff_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_span_diff["changes"], 0);
    assert!(r_span_diff["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"));
    assert_single_table(&s_span_diff.doc, 1, 2, "incompatible span with replaced media");
    assert_table_image(&s_span_diff.doc, &base_png, "incompatible span with replaced media");
    let t_span = s_span_diff.doc.body[0].as_table().unwrap();
    assert_eq!([t_span.rows[0].cells[0].span(), t_span.rows[0].cells[1].span()], [1, 2]);

    // Nested tables up to MAX_TABLE_DEPTH (18 levels, leaf at depth 17) recursively retain one
    // table per nesting level and track replaced image bytes at the leaf.
    let make_nested_table_doc = |levels: usize, bytes: Vec<u8>| -> Document {
        let mut d = Document::new();
        let k = d.add_media(bytes, "png");
        let mut p = Paragraph::with_text("Deep", CharProps::default());
        let at = p.len();
        p.insert_object(
            at,
            InlineObject::Image {
                media: k,
                w: 50.0,
                h: 50.0,
                alt: "deep".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        let mut blk = Block::Para(p);
        for _ in 0..levels {
            let mut t = wordcraft_doc::table::Table::new(1, 1, 200.0);
            // Every OOXML table cell containing a nested table ends with a trailing paragraph.
            t.rows[0].cells[0].blocks = vec![Arc::new(blk), Arc::new(Block::Para(Paragraph::new()))];
            blk = Block::Table(t);
        }
        d.body = vec![Arc::new(blk), Arc::new(Block::Para(Paragraph::new()))];
        d
    };
    let deep_path = tmp.path("tbl-deep.docx");
    crate::io::save_path(&deep_path, &make_nested_table_doc(wordcraft_doc::table::MAX_TABLE_DEPTH, rev_png.clone())).unwrap();
    let mut s_deep = Session::new(make_nested_table_doc(wordcraft_doc::table::MAX_TABLE_DEPTH, base_png.clone()));
    let r_deep = s_deep.run("review.compare", &json!({"path": deep_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_deep["changes"], 1, "replaced image at MAX_TABLE_DEPTH must still be tracked");
    assert!(!r_deep["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"));
    let mut cur_blocks = &s_deep.doc.body;
    for level in 0..wordcraft_doc::table::MAX_TABLE_DEPTH {
        let lvl_tables: Vec<&wordcraft_doc::table::Table> = cur_blocks.iter().filter_map(|b| b.as_table()).collect();
        assert_eq!(lvl_tables.len(), 1, "level {level} must retain one recursively diffed table");
        cur_blocks = &lvl_tables[0].rows[0].cells[0].blocks;
    }
    let leaf_p = cur_blocks[0].as_para().expect("innermost cell holds leaf paragraph");
    assert_eq!(leaf_p.plain_text(), "Deep");
    let leaf_objs: Vec<(usize, &InlineObject)> = leaf_p.objects_with_offsets().collect();
    assert_eq!(leaf_objs.len(), 2, "leaf at MAX_TABLE_DEPTH holds both deleted and inserted images");
    let (off_d, InlineObject::Image { media: md, .. }) = leaf_objs[0] else { panic!("expected base leaf image") };
    let (off_i, InlineObject::Image { media: mi, .. }) = leaf_objs[1] else { panic!("expected revised leaf image") };
    assert!(leaf_p.props_of_char(off_d).del.is_some() && leaf_p.props_of_char(off_d).ins.is_none());
    assert!(leaf_p.props_of_char(off_i).ins.is_some() && leaf_p.props_of_char(off_i).del.is_none());
    assert_eq!(s_deep.doc.media.get(md).map(|b| &**b), Some(&base_png));
    assert_eq!(s_deep.doc.media.get(mi).map(|b| &**b), Some(&rev_png));

    // Beyond MAX_TABLE_DEPTH (19 nested tables, reaching depth == MAX_TABLE_DEPTH): defers structural
    // replacement (single table, no duplicate empty shell) and reports `tables` in notHonoured.
    let over_depth_path = tmp.path("tbl-over-depth.docx");
    crate::io::save_path(&over_depth_path, &make_nested_table_doc(wordcraft_doc::table::MAX_TABLE_DEPTH + 1, rev_png.clone())).unwrap();
    let mut s_over = Session::new(make_nested_table_doc(wordcraft_doc::table::MAX_TABLE_DEPTH + 1, base_png.clone()));
    let r_over = s_over.run("review.compare", &json!({"path": over_depth_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_over["changes"], 0);
    assert!(
        r_over["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"),
        "tables beyond MAX_TABLE_DEPTH with replaced media must report `tables` in notHonoured"
    );
    let mut over_blocks = &s_over.doc.body;
    for _ in 0..wordcraft_doc::table::MAX_TABLE_DEPTH {
        let lvl_tables: Vec<&wordcraft_doc::table::Table> = over_blocks.iter().filter_map(|b| b.as_table()).collect();
        assert_eq!(lvl_tables.len(), 1);
        over_blocks = &lvl_tables[0].rows[0].cells[0].blocks;
    }
    let cap_tables: Vec<&wordcraft_doc::table::Table> = over_blocks.iter().filter_map(|b| b.as_table()).collect();
    assert_eq!(cap_tables.len(), 1, "at depth == MAX_TABLE_DEPTH, keeps single table without duplicate shell");
    let over_leaf_p = cap_tables[0].rows[0].cells[0].blocks[0].as_para().expect("over-depth leaf para");
    let over_leaf_objs: Vec<(usize, &InlineObject)> = over_leaf_p.objects_with_offsets().collect();
    assert_eq!(over_leaf_objs.len(), 1, "over-depth table preserves single original image");
    let InlineObject::Image { media: m_over, .. } = over_leaf_objs[0].1 else { panic!("expected over-depth image") };
    assert_eq!(s_over.doc.media.get(m_over).map(|b| &**b), Some(&base_png));
}

/// #6086: Compatible tables with replaced media track table, row, and cell property differences
/// via undoable `fmt_change` revisions; image-free layout-only grid differences keep the old
/// single-table behavior without emitting two tables, and changed grid widths combined with
/// replaced media defer structural replacement when `formatting` is enabled (reporting `"tables"`
/// in `notHonoured`) while tracking the replaced media when `formatting` is false.
#[test]
fn compare_unchanged_text_table_tracks_table_row_cell_props_and_grid_widths() {
    let tmp = TempTestDir::new("wc-compare-tbl-props");
    let base_png = vec![0x89, b'P', b'N', b'G', 11, 22, 33, 44];
    let rev_png = vec![0x89, b'P', b'N', b'G', 55, 66, 77, 88];

    let make_styled_table_doc = |bytes: Vec<u8>, styled: bool, width: f32| -> Document {
        let mut d = Document::new();
        let k = d.add_media(bytes, "png");
        let mut p = Paragraph::with_text("Logo", CharProps::default());
        let at = p.len();
        p.insert_object(
            at,
            InlineObject::Image {
                media: k,
                w: 100.0,
                h: 60.0,
                alt: "logo".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        let mut t = wordcraft_doc::table::Table::new(1, 1, width);
        if styled {
            t.props.align = Some(wordcraft_doc::props::Align::Center);
            t.rows[0].props.cant_split = true;
            t.rows[0].cells[0].props.shading = Some(wordcraft_doc::props::Rgb(0xEE, 0xFF, 0xDD));
        }
        t.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(p))];
        d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::new()))];
        d
    };

    let rev_styled_path = tmp.path("rev-styled.docx");
    crate::io::save_path(&rev_styled_path, &make_styled_table_doc(rev_png.clone(), true, 200.0)).unwrap();

    let mut s = Session::new(make_styled_table_doc(base_png.clone(), false, 200.0));
    let r = s.run("review.compare", &json!({"path": rev_styled_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r["changes"], 4, "table, row, cell property changes + replaced cell image count as 4 changes");
    assert!(!r["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"));
    let t = s.doc.body[0].as_table().unwrap();
    assert!(t.props.fmt_change.is_some(), "table property change recorded");
    assert!(t.rows[0].props.fmt_change.is_some(), "row property change recorded");
    assert!(t.rows[0].cells[0].props.fmt_change.is_some(), "cell property change recorded");

    let cmp_styled_path = tmp.path("cmp-styled.docx");
    crate::io::save_path(&cmp_styled_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_styled_path).unwrap();

    let mut accepted = Session::new(reopened.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let t_acc = accepted.doc.body[0].as_table().unwrap();
    assert_eq!(t_acc.props.align, Some(wordcraft_doc::props::Align::Center));
    assert!(t_acc.rows[0].props.cant_split);
    assert_eq!(t_acc.rows[0].cells[0].props.shading, Some(wordcraft_doc::props::Rgb(0xEE, 0xFF, 0xDD)));

    let mut rejected = Session::new(reopened);
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = rejected.doc.body[0].as_table().unwrap();
    assert_eq!(t_rej.props.align, None, "Reject All restores original table alignment");
    assert!(!t_rej.rows[0].props.cant_split, "Reject All restores original row cant_split");
    assert_eq!(t_rej.rows[0].cells[0].props.shading, None, "Reject All restores original cell shading");
    let p_rej = t_rej.rows[0].cells[0].blocks[0].as_para().unwrap();
    let objs_rej: Vec<(usize, &InlineObject)> = p_rej.objects_with_offsets().collect();
    assert_eq!(objs_rej.len(), 1);
    let InlineObject::Image { media: m_rej, .. } = objs_rej[0].1 else { panic!("expected image") };
    assert_eq!(rejected.doc.media.get(m_rej).map(|b| &**b), Some(&base_png));

    // Layout/formatting-only differences with identical media keep single-table behavior.
    let rev_fmt_only_path = tmp.path("rev-fmt-only.docx");
    crate::io::save_path(&rev_fmt_only_path, &make_styled_table_doc(base_png.clone(), true, 200.0)).unwrap();
    let mut s_no_fmt = Session::new(make_styled_table_doc(base_png.clone(), false, 200.0));
    let r_no_fmt =
        s_no_fmt.run("review.compare", &json!({"path": rev_fmt_only_path.to_string_lossy(), "showIn": "new", "formatting": false})).unwrap();
    assert_eq!(r_no_fmt["changes"], 0);
    assert_eq!(s_no_fmt.doc.body.iter().filter(|b| b.as_table().is_some()).count(), 1);

    // Image-free table with identical cell text and only a changed column width:
    // keeps the old single-table behavior without emitting two tables or empty shells.
    let make_grid_doc = |width: f32| -> Document {
        let mut d = Document::new();
        let mut t = wordcraft_doc::table::Table::new(1, 1, width);
        t.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(Paragraph::with_text("Cell", CharProps::default())))];
        d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::new()))];
        d
    };
    let grid_path = tmp.path("rev-grid.docx");
    crate::io::save_path(&grid_path, &make_grid_doc(260.0)).unwrap();
    let mut s_grid = Session::new(make_grid_doc(200.0));
    let r_grid = s_grid.run("review.compare", &json!({"path": grid_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_grid["changes"], 0, "image-free grid width match keeps old single-table behavior");
    assert!(!r_grid["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"));

    let assert_single_grid_table = |doc: &Document| {
        let tables: Vec<&wordcraft_doc::table::Table> = doc.body.iter().filter_map(|b| b.as_table()).collect();
        assert_eq!(tables.len(), 1, "must keep a single table with no duplicate empty shell");
        assert_eq!(tables[0].grid, vec![260.0]);
        let p = tables[0].rows[0].cells[0].blocks[0].as_para().unwrap();
        assert_eq!(p.plain_text(), "Cell");
        assert!(p.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none()));
    };
    assert_single_grid_table(&s_grid.doc);

    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut s_res = Session::new(s_grid.doc.clone());
        s_res.run(cmd, &json!({})).unwrap();
        assert_single_grid_table(&s_res.doc);
    }

    let cmp_grid_path = tmp.path("cmp-grid.docx");
    crate::io::save_path(&cmp_grid_path, &s_grid.doc).unwrap();
    let reopened_grid = crate::io::open_path(&cmp_grid_path).unwrap();
    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut s_res = Session::new(reopened_grid.clone());
        s_res.run(cmd, &json!({})).unwrap();
        assert_single_grid_table(&s_res.doc);
    }

    // Replaced image + changed column grid width:
    // - with formatting enabled: incompatible grid width defers structural change and reports `tables`;
    // - with formatting disabled: tracks the replaced image in the single table.
    let grid_img_path = tmp.path("rev-grid-img.docx");
    crate::io::save_path(&grid_img_path, &make_styled_table_doc(rev_png.clone(), false, 260.0)).unwrap();
    let mut s_grid_img = Session::new(make_styled_table_doc(base_png.clone(), false, 200.0));
    let r_grid_img = s_grid_img.run("review.compare", &json!({"path": grid_img_path.to_string_lossy(), "showIn": "new"})).unwrap();
    assert_eq!(r_grid_img["changes"], 0);
    assert!(r_grid_img["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"));
    assert_eq!(s_grid_img.doc.body.iter().filter(|b| b.as_table().is_some()).count(), 1);
    let t_grid_img = s_grid_img.doc.body[0].as_table().unwrap();
    assert_eq!(t_grid_img.grid, vec![200.0], "unsupported grid+media fallback preserves original table grid");
    let assert_grid_base_img = |doc: &Document, label: &str| {
        let p = doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap();
        let objs: Vec<(usize, &InlineObject)> = p.objects_with_offsets().collect();
        assert_eq!(objs.len(), 1, "{label}");
        let InlineObject::Image { media, .. } = objs[0].1 else { panic!("expected image") };
        assert_eq!(doc.media.get(media).map(|b| &**b), Some(&base_png), "{label}");
    };
    assert_grid_base_img(&s_grid_img.doc, "unsupported grid+media fallback preserves original image");
    let mut s_grid_img_kept = Session::new(s_grid_img.doc.clone());
    s_grid_img_kept.run("review.rejectAll", &json!({})).unwrap();
    assert_grid_base_img(&s_grid_img_kept.doc, "unsupported grid+media rejectAll keeps original image");

    let mut s_grid_img_nf = Session::new(make_styled_table_doc(base_png.clone(), false, 200.0));
    let r_grid_img_nf =
        s_grid_img_nf.run("review.compare", &json!({"path": grid_img_path.to_string_lossy(), "showIn": "new", "formatting": false})).unwrap();
    assert_eq!(r_grid_img_nf["changes"], 1, "with formatting false, replaced image inside grid-changed table is tracked");
    assert!(!r_grid_img_nf["notHonoured"].as_array().unwrap().iter().any(|v| v == "tables"));
    assert_eq!(s_grid_img_nf.doc.body.iter().filter(|b| b.as_table().is_some()).count(), 1);
    let mut s_grid_img_rej = Session::new(s_grid_img_nf.doc.clone());
    s_grid_img_rej.run("review.rejectAll", &json!({})).unwrap();
    let p_grid_rej = s_grid_img_rej.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap();
    let objs_grid_rej: Vec<(usize, &InlineObject)> = p_grid_rej.objects_with_offsets().collect();
    assert_eq!(objs_grid_rej.len(), 1);
    let InlineObject::Image { media: m_grid_rej, .. } = objs_grid_rej[0].1 else { panic!("expected image") };
    assert_eq!(s_grid_img_rej.doc.media.get(m_grid_rej).map(|b| &**b), Some(&base_png));
}

#[test]
fn compare_with_a_revised_file_keeps_its_text_boxes_backed() {
    // Text boxes in both documents, the revised one from a file: every anchor in the result
    // shows a text box story of the result, and both documents' boxes are there, marked.
    fn with_boxes(text: &str, boxes: &[(usize, usize, &str)]) -> Session {
        let mut s = Session::new(Document::from_text(text));
        for (para, off, text) in boxes {
            s.run("caret.set", &json!({"pos": Pos::body(*para, *off)})).unwrap();
            s.run("insert.textBox", &json!({"text": text})).unwrap();
        }
        s
    }
    /// Each text box anchored in the body: its story's text, and whether its anchor is deleted
    /// or inserted.
    fn boxes(d: &Document) -> Vec<(String, bool, bool)> {
        let mut out = Vec::new();
        for path in d.para_paths(StoryRef::Body) {
            let p = d.para(StoryRef::Body, &path).unwrap();
            for (off, o) in p.objects_with_offsets() {
                for id in o.text_boxes() {
                    let part = d.parts.get(&id).unwrap_or_else(|| panic!("an anchor shows story {id}, which the result lacks"));
                    assert_eq!(part.kind, wordcraft_doc::PartKind::TextBox, "story {id}");
                    let c = p.props_of_char(off);
                    out.push((d.plain_text(StoryRef::Part(id)), c.del.is_some(), c.ins.is_some()));
                }
            }
        }
        out.sort();
        out
    }
    let rev = with_boxes("Body one.\nNew middle.\nKeep.", &[(1, "New middle.".len(), "Revised box."), (2, "Keep.".len(), "Kept box.")]);
    let path = std::env::temp_dir().join(format!("wc-compare-boxes-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev.doc).unwrap();
    let t = |t: &str, del, ins| (t.to_string(), del, ins);
    for show_in in ["original", "revised", "new"] {
        for (then, left) in [("review.acceptAll", "Revised box."), ("review.rejectAll", "Original box.")] {
            let mut s = with_boxes("Body one.\nOld middle.\nKeep.", &[(1, "Old middle.".len(), "Original box."), (2, "Keep.".len(), "Kept box.")]);
            s.run("review.compare", &json!({"path": path.to_string_lossy(), "showIn": show_in})).unwrap();
            assert_eq!(boxes(&s.doc), [t("Kept box.", false, false), t("Original box.", true, false), t("Revised box.", false, true)], "{show_in}");
            s.run(then, &json!({})).unwrap();
            assert_eq!(boxes(&s.doc), [t("Kept box.", false, false), t(left, false, false)], "{show_in} {then}");
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn compare_keeps_the_revised_instruction_of_a_field_whose_result_is_unchanged() {
    // #6271: only an IF field's condition changed; it still shows "Done". Word keeps the revised
    // field code, unmarked (the code is content, not a revision).
    fn with_if(instr: &str) -> Document {
        let mut d = Document::from_text("Status:  today.");
        let field = wordcraft_doc::InlineObject::Field {
            instr: instr.into(),
            result: "Done".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object("Status: ".len(), field, &Default::default()).unwrap();
        d
    }
    /// Each field in the body: its code, its result, and whether the paragraph has any tracked
    /// change.
    fn fields(d: &Document) -> Vec<(String, String, bool)> {
        let mut out = Vec::new();
        for path in d.para_paths(StoryRef::Body) {
            let p = d.para(StoryRef::Body, &path).unwrap();
            let marked = p.runs.iter().any(|r| r.props.ins.is_some() || r.props.del.is_some());
            for o in &p.objects {
                if let wordcraft_doc::InlineObject::Field { instr, result, .. } = o {
                    out.push((instr.trim().to_string(), result.clone(), marked));
                }
            }
        }
        out
    }
    let revised = r#"IF 2 = 2 "Done" "Open""#;
    let path = std::env::temp_dir().join(format!("wc-compare-if-{}.docx", std::process::id()));
    crate::io::save_path(&path, &with_if(revised)).unwrap();
    let mut s = Session::new(with_if(r#"IF 1 = 1 "Done" "Open""#));
    s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    let want = vec![(revised.to_string(), "Done".to_string(), false)];
    assert_eq!(fields(&s.doc), want);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Status: Done today.");
    // The saved result keeps the revised code too.
    let out = std::env::temp_dir().join(format!("wc-compare-if-out-{}.docx", std::process::id()));
    crate::io::save_path(&out, &s.doc).unwrap();
    let reopened = crate::io::open_path(&out).unwrap();
    let _ = std::fs::remove_file(&out);
    assert_eq!(fields(&reopened), want);
}

/// A revised paragraph's pending tracked deletion survives Compare on a matched paragraph: only
/// its formatting records are cleared, so Accept All still removes the deleted text.
#[test]
fn compare_keeps_pending_deletions_on_a_matched_paragraph() {
    let orig = Document::from_text("Hello brave world.");
    let mut rev = Document::from_text("Hello brave world.");
    rev.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Other", ""));
    rev.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().format("Hello ".len(), "Hello brave ".len(), &|c| c.del = Some(0)).unwrap();
    let path = std::env::temp_dir().join(format!("wc-compare-pending-del-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();

    let mut s = Session::new(orig);
    let res = s.run("review.compare", &json!({"path": path.to_string_lossy()}));
    let _ = std::fs::remove_file(&path);
    res.unwrap();

    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let del = p.runs.iter().find_map(|r| r.props.del).expect("the pending deletion is kept");
    let rev = s.doc.revisions.get(del as usize).expect("the deletion's revision is in the result");
    assert_eq!((rev.kind, rev.author.as_str()), (RevisionKind::Delete, "Other"), "the deletion stays its original author's");
    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(accepted.doc.plain_text(StoryRef::Body), "Hello world.");
}

/// The revised document's pending insertions and deletions keep their authors in the result, once
/// per revision, in matched paragraphs and matched table cells alike; an id its list doesn't have
/// falls back to Compare's own revision instead of dangling.
#[test]
fn compare_imports_the_revisions_of_kept_pending_changes_once_each() {
    use wordcraft_doc::table::{Cell, Row, Table};
    let build = |dangling: bool| {
        let mut d = Document::from_text("Hello brave world.");
        d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Other", ""));
        d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Third", ""));
        let p = d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        p.format("Hello ".len(), "Hello brave".len(), &|c| c.del = Some(0)).unwrap();
        p.format("Hello brave ".len(), "Hello brave wor".len(), &|c| c.del = Some(0)).unwrap();
        p.format("Hello brave wor".len(), "Hello brave world".len(), &|c| c.ins = Some(if dangling { 9 } else { 1 })).unwrap();
        let mut cell = Cell::with_text("Cell text");
        if let Some(Block::Para(cp)) = cell.blocks.first_mut().map(Arc::make_mut) {
            cp.format(0, 4, &|c| c.del = Some(0)).unwrap();
        }
        let t = Table { grid: vec![100.0], rows: vec![Row { cells: vec![cell], ..Default::default() }], ..Default::default() };
        d.body.push(Arc::new(Block::Table(t)));
        d.body.push(para_block(Paragraph::new()));
        d
    };
    let mut orig = build(false);
    orig.revisions.clear();
    for b in &mut orig.body {
        if let Block::Para(p) = Arc::make_mut(b) {
            let len = p.len();
            p.format(0, len, &|c| {
                c.ins = None;
                c.del = None;
            })
            .unwrap();
        }
    }
    if let Some(Block::Table(t)) = orig.body.get_mut(1).map(Arc::make_mut)
        && let Some(Block::Para(cp)) = t.rows[0].cells[0].blocks.first_mut().map(Arc::make_mut)
    {
        let len = cp.len();
        cp.format(0, len, &|c| c.del = None).unwrap();
    }
    let author_of = |s: &Session, id: u32| s.doc.revisions.get(id as usize).map(|r| (r.kind, r.author.clone()));

    let (s, _) = compare_saved_json("import_revs", orig.clone(), &build(false), json!({"author": "Comparer"}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let dels: Vec<u32> = p.runs.iter().filter_map(|r| r.props.del).collect();
    let inss: Vec<u32> = p.runs.iter().filter_map(|r| r.props.ins).collect();
    assert!(!dels.is_empty() && dels.iter().all(|&d| author_of(&s, d) == Some((RevisionKind::Delete, "Other".into()))));
    assert!(!inss.is_empty() && inss.iter().all(|&i| author_of(&s, i) == Some((RevisionKind::Insert, "Third".into()))));
    let other = s.doc.revisions.iter().filter(|r| r.author == "Other").count();
    assert_eq!(other, 1, "one entry per revised revision, however many runs carry it");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    let cell_del =
        t.rows[0].cells[0].blocks[0].as_para().unwrap().runs.iter().find_map(|r| r.props.del).expect("the cell's pending deletion is kept");
    assert_eq!(author_of(&s, cell_del), Some((RevisionKind::Delete, "Other".into())), "a matched table cell's too");
    assert_eq!(dels[0], cell_del, "the same revised revision is the same result revision everywhere");

    let (s, _) = compare_saved_json("import_revs_dangling", orig, &build(true), json!({"author": "Comparer"}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    for id in p.runs.iter().flat_map(|r| r.props.ins.into_iter().chain(r.props.del)) {
        assert!(s.doc.revisions.get(id as usize).is_some(), "no pending change names a revision the result lacks");
    }
    let insertion = p.props_of_char("Hello brave wor".len()).ins.expect("the dangling insertion survives with a fallback revision");
    assert_eq!(author_of(&s, insertion), Some((RevisionKind::Insert, "Comparer".into())));
}

#[test]
fn compare_keeps_same_named_moves_independent() {
    let original_from = "Before: Original sentence.";
    let original_to = "After: Original sentence.";
    let revised_from = "Before: Revised sentence.";
    let revised_to = "After: Revised sentence.";
    let mut original = Document::from_text(&[original_from, original_to, revised_from, revised_to].join("\n"));
    let mut revised = Document::from_text(&[revised_from, revised_to].join("\n"));
    // Compare keeps the original-only paragraphs and adopts the matching revised paragraphs.
    for (doc, author) in [(&mut original, "Original"), (&mut revised, "Revised")] {
        for kind in [RevisionKind::Delete, RevisionKind::Insert] {
            let mut rev = wordcraft_doc::Revision::new(kind, author, "");
            rev.move_name = Some("move1".into());
            doc.revisions.push(rev);
        }
        for (block, prefix) in ["Before: ", "After: "].into_iter().enumerate() {
            let p = doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(block)).unwrap();
            p.format(prefix.len(), p.len(), &|c| {
                if block == 0 {
                    c.del = Some(0);
                } else {
                    c.ins = Some(1);
                }
            })
            .unwrap();
        }
    }
    let (compared, _) = compare_saved_json("same_named_moves", original, &revised, json!({"author": "Comparer"}));
    let balloons = crate::cmd::review::move_changes(&compared);

    for (target, other, author, from, to) in [(2, 0, "Revised", revised_from, revised_to), (0, 2, "Original", original_from, original_to)] {
        for (cmd, accepted) in [("review.accept", true), ("review.reject", false)] {
            let mut s = Session::new(compared.doc.clone());
            s.run("caret.set", &json!({"pos": Pos::body(target + 1, "After: ".len() + 1)})).unwrap();
            s.run(cmd, &json!({})).unwrap();

            assert!(
                s.doc.body[other..other + 2] == compared.doc.body[other..other + 2],
                "{cmd} on {author}'s destination must leave both ends of the other move untouched ({} move balloons before resolution)",
                balloons.len()
            );
            let source = s.doc.body[target].as_para().unwrap();
            let destination = s.doc.body[target + 1].as_para().unwrap();
            assert_eq!(source.plain_text(), if accepted { "Before: " } else { from });
            assert_eq!(destination.plain_text(), if accepted { to } else { "After: " });
            assert!(
                source
                    .runs
                    .iter()
                    .chain(&destination.runs)
                    .all(|r| { s.doc.move_name(r.props.ins).is_none() && s.doc.move_name(r.props.del).is_none() })
            );
        }
    }
    assert_eq!(balloons.len(), 4, "each move has its own source and destination balloons");
}

#[test]
fn compare_strips_source_revisions_when_keeping_a_revised_field_instruction() {
    fn with_if(instr: &str) -> Document {
        let mut d = Document::from_text("Status:  today.");
        let field = wordcraft_doc::InlineObject::Field {
            instr: instr.into(),
            result: "Done".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object("Status: ".len(), field, &Default::default()).unwrap();
        d
    }
    let revised_instr = r#"IF 2 = 2 "Done" "Open""#;
    let orig = with_if(r#"IF 1 = 1 "Done" "Open""#);
    let mut rev = with_if(revised_instr);
    rev.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Other", ""));
    rev.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Other", ""));
    {
        let p = rev.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let len = p.len();
        p.format(0, "Status: ".len(), &|c| c.ins = Some(0)).unwrap();
        p.format(len - " today.".len(), len, &|c| c.del = Some(1)).unwrap();
    }

    let path = std::env::temp_dir().join(format!("wc-compare-if-srcrevs-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();
    let reopened = crate::io::open_path(&path).unwrap();
    let check_p = reopened.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(check_p.props_of_char(0).ins.is_some(), "source insertion on \"Status: \" must survive DOCX round-trip");
    assert!(check_p.props_of_char(check_p.len() - 1).del.is_some(), "source deletion on \" today.\" must survive DOCX round-trip");

    let mut s = Session::new(orig);
    let res = s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(res["changes"], 0);

    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    // Formatting records of the source never carry over; its pending insertion and deletion do.
    assert!(p.runs.iter().all(|r| r.props.fmt_change.is_none()));
    assert!(p.mark.fmt_change.is_none());
    assert!(p.props.fmt_change.is_none() && p.props.num_change.is_none());
    assert!(p.runs.iter().any(|r| r.props.ins.is_some()), "the source's pending insertion is kept");
    assert!(p.runs.iter().any(|r| r.props.del.is_some()), "the source's pending deletion is kept");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Status: Done today.");
    let field_info: Vec<(String, String)> = p
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::Field { instr, result, .. } => Some((instr.trim().to_string(), result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(field_info, vec![(revised_instr.to_string(), "Done".to_string())]);

    // The kept marks belong to the revised document's author, not to Compare.
    let author_of = |id: Option<u32>| id.and_then(|i| s.doc.revisions.get(i as usize)).map(|r| (r.kind, r.author.clone()));
    assert_eq!(author_of(p.runs.iter().find_map(|r| r.props.ins)), Some((RevisionKind::Insert, "Other".to_string())));
    assert_eq!(author_of(p.runs.iter().find_map(|r| r.props.del)), Some((RevisionKind::Delete, "Other".to_string())));

    let mut accepted = Session::new(s.doc.clone());
    s.run("review.rejectAll", &json!({})).unwrap();
    accepted.run("review.acceptAll", &json!({})).unwrap();
    // The kept insertion and deletion resolve as pending revisions: Accept All drops the deleted
    // text and Reject All the inserted text. Either way the revised field instruction stays.
    assert_eq!(accepted.doc.plain_text(StoryRef::Body), "Status: Done");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Done today.");
    for (label, doc) in [("rejectAll", &s.doc), ("acceptAll", &accepted.doc)] {
        let resolved_p = doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let resolved_fields: Vec<(String, String)> = resolved_p
            .objects
            .iter()
            .filter_map(|o| match o {
                InlineObject::Field { instr, result, .. } => Some((instr.trim().to_string(), result.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(resolved_fields, vec![(revised_instr.to_string(), "Done".to_string())], "{label}");
    }
}

#[test]
fn compare_marks_a_changed_field_without_a_result() {
    // An XE index entry shows nothing, so its code is all there is to compare: a changed entry
    // stays a tracked change, which Reject All undoes and Accept All keeps.
    fn with_xe(entry: &str) -> Document {
        let mut d = Document::from_text("Fruit  here.");
        let field = wordcraft_doc::InlineObject::Field {
            instr: format!(r#" XE "{entry}" "#),
            result: String::new(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object("Fruit ".len(), field, &Default::default()).unwrap();
        d
    }
    fn codes(d: &Document) -> Vec<String> {
        let mut out = Vec::new();
        for path in d.para_paths(StoryRef::Body) {
            for o in &d.para(StoryRef::Body, &path).unwrap().objects {
                if let wordcraft_doc::InlineObject::Field { instr, .. } = o {
                    out.push(instr.trim().to_string());
                }
            }
        }
        out
    }
    let path = std::env::temp_dir().join(format!("wc-compare-xe-{}.docx", std::process::id()));
    crate::io::save_path(&path, &with_xe("Banana")).unwrap();
    for (then, left) in [("review.acceptAll", r#"XE "Banana""#), ("review.rejectAll", r#"XE "Apple""#)] {
        let mut s = Session::new(with_xe("Apple"));
        s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
        let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        assert!(p.runs.iter().any(|r| r.props.ins.is_some()), "the revised entry is marked inserted");
        assert!(p.runs.iter().any(|r| r.props.del.is_some()), "the original entry is marked deleted");
        s.run(then, &json!({})).unwrap();
        assert_eq!(codes(&s.doc), [left], "{then}");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Fruit  here.", "{then}");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn compare_bounds_total_diff_work() {
    // Many long, slightly different paragraphs: each pair alone fits one comparison table,
    // but the work over all pairs must stay bounded. Pairs past the budget are compared
    // whole (deleted and inserted), and every pair still counts as a change.
    let words = 3000;
    let paras = 12;
    let doc = |rev: bool| -> String {
        (0..paras)
            .map(|p| (0..words).map(|w| if w % 10 == 0 && rev { format!("x{p}w{w}") } else { format!("p{p}w{w}") }).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (original, revised) = (doc(false), doc(true));
    let mut s = Session::new(Document::from_text(&original));
    let r = s.run("review.compare", &json!({"text": revised})).unwrap();
    assert_eq!(r["changes"], paras);
    // A pair diffed word by word keeps most of its text unmarked; one replaced whole keeps
    // only its common start and end.
    let word_diffed = |b: &Arc<Block>| {
        let p = b.as_para().unwrap();
        let same: usize = p.run_ranges().filter(|(_, c)| c.ins.is_none() && c.del.is_none()).map(|(r, _)| r.len()).sum();
        same * 2 > p.text.len()
    };
    assert!(word_diffed(&s.doc.body[0]));
    let diffed = s.doc.body.iter().filter(|b| word_diffed(b)).count() as u64;
    let cells = (words as u64) * (words as u64);
    assert!(diffed * cells <= 50_000_000 + cells, "{diffed} pairs diffed word by word");
    assert!(!word_diffed(s.doc.body.last().unwrap()));
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), revised);
}

/// Verifies that moving a paragraph past `MAX_LCS` in a long document does not cascade into false
/// revisions in the tail, asserting exact changed block indices, text, and edit types.
#[test]
fn compare_lcs_window_move_past_cap_does_not_cascade_false_revisions() {
    // Issue #6110: 4,600 blocks where prefix/suffix trim is zeroed (substitutions at blocks 0
    // and 4599) and a record moves from index 100 to index 4400 (past MAX_LCS = 4000).
    // Without chunking/continuation past the window, the tail misaligns and positional pairing
    // marks ~202 paragraphs instead of the true 4 changes (substitutions at 0 and 4599,
    // deletion at 100, insertion at 4400).
    let total = 4600;
    let mut orig_paras: Vec<String> = (0..total).map(|i| format!("Record {i} has alpha beta gamma payload.")).collect();
    let mut rev_paras = orig_paras.clone();
    // Zero out prefix trim: substitution at 0
    orig_paras[0] = "Record 0 has alpha beta gamma original.".into();
    rev_paras[0] = "Record 0 has alpha beta gamma revised.".into();
    // Zero out suffix trim: substitution at 4599
    orig_paras[total - 1] = format!("Record {} has alpha beta gamma original.", total - 1);
    rev_paras[total - 1] = format!("Record {} has alpha beta gamma revised.", total - 1);
    // Move record 100 to 4400
    let moved = orig_paras[100].clone();
    rev_paras.remove(100);
    rev_paras.insert(4400, moved);

    let original = orig_paras.join("\n");
    let revised = rev_paras.join("\n");

    let mut s = Session::new(Document::from_text(&original));
    let r = s.run("review.compare", &json!({"text": revised})).unwrap();

    // The true number of changed paragraphs is 4 (the two substitutions, the move's deletion,
    // and the move's insertion). On unpatched code, window truncation misaligned the tail
    // and marked ~202 paragraphs.
    assert_eq!(r["changes"], 4, "move past MAX_LCS cap must not cascade into false revisions in the tail");

    // In s.doc.body (total 4601 blocks: 4598 unchanged, 1 del at 100, 1 ins at 4401, 2 substituted at 0 and 4600):
    let changed_blocks: Vec<(usize, String)> = s
        .doc
        .body
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| {
            let p = b.as_para()?;
            let has_change = p.mark.del.is_some() || p.mark.ins.is_some() || p.runs.iter().any(|r| r.props.del.is_some() || r.props.ins.is_some());
            if has_change { Some((idx, p.plain_text())) } else { None }
        })
        .collect();

    assert_eq!(changed_blocks.len(), 4);
    assert_eq!(changed_blocks[0], (0, "Record 0 has alpha beta gamma original.revised.".into()));
    assert_eq!(changed_blocks[1], (100, "Record 100 has alpha beta gamma payload.".into()));
    assert_eq!(changed_blocks[2], (4401, "Record 100 has alpha beta gamma payload.".into()));
    assert_eq!(changed_blocks[3], (4600, "Record 4599 has alpha beta gamma original.revised.".into()));

    // Verify exact change types on those blocks:
    let b0 = s.doc.body[0].as_para().unwrap();
    assert!(b0.runs.iter().any(|r| r.props.del.is_some()) && b0.runs.iter().any(|r| r.props.ins.is_some()), "block 0 is text replacement");
    let b100 = s.doc.body[100].as_para().unwrap();
    assert!(b100.runs.iter().all(|r| r.props.del.is_some()) && b100.mark.del.is_some(), "block 100 is deleted whole");
    let b4401 = s.doc.body[4401].as_para().unwrap();
    assert!(b4401.runs.iter().all(|r| r.props.ins.is_some()) && b4401.mark.ins.is_some(), "block 4401 is inserted whole");
    let b4600 = s.doc.body[4600].as_para().unwrap();
    assert!(b4600.runs.iter().any(|r| r.props.del.is_some()) && b4600.runs.iter().any(|r| r.props.ins.is_some()), "block 4600 is text replacement");

    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), revised);
}

fn assert_whole_block_mark_compare(from: &str, to: &str, expected_mid: &str, is_del: bool, preserve_bold: bool) {
    let expected_empty = |text: &str| text.split('\n').filter(|line| line.is_empty()).count();
    let from_len = from.split('\n').count();
    let to_len = to.split('\n').count();
    let mut s = Session::new(Document::from_text(from));
    if preserve_bold && let Some(Block::Para(p)) = s.doc.body.get_mut(1).map(Arc::make_mut) {
        p.mark.bold = Some(true);
    }
    s.run("review.compare", &json!({"text": to})).unwrap();

    assert_eq!(s.doc.body.len(), 3);
    let mid = s.doc.body[1].as_para().expect("block 1 must be paragraph");
    assert_eq!(mid.plain_text(), expected_mid);
    if expected_mid.is_empty() {
        assert_eq!(mid.len(), 0);
    }
    if is_del {
        assert!(mid.mark.del.is_some(), "whole-block delete must record revision on paragraph mark");
    } else {
        assert!(mid.mark.ins.is_some(), "whole-block insert must record revision on paragraph mark");
    }
    if preserve_bold {
        assert_eq!(mid.mark.bold, Some(true), "paragraph mark formatting must be preserved on deleted block");
    }

    let mut s_rej = Session::new(s.doc.clone());
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_rej.doc.plain_text(StoryRef::Body), from);
    assert_eq!(s_rej.doc.body.len(), from_len);
    assert_eq!(empty_paras(&s_rej), expected_empty(from), "rejecting a whole-block revision changed empty paragraph count");

    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), to);
    assert_eq!(s.doc.body.len(), to_len);
    assert_eq!(empty_paras(&s), expected_empty(to), "accepting a whole-block revision changed empty paragraph count");
}

/// Verifies that `mark_block` records paragraph mark revisions on whole-block deletions,
/// whole-block insertions, empty paragraphs, and ensures clean resolution via `review.acceptAll`
/// and `review.rejectAll`.
#[test]
fn compare_mark_block_records_paragraph_mark_revisions_on_whole_block_changes() {
    // Whole block delete/insert: test with differing paragraph count so whole-block paths trigger
    let orig_multi = "Keep start.\nDelete me.\nKeep end.";
    let rev_multi = "Keep start.\nKeep end.";
    assert_whole_block_mark_compare(orig_multi, rev_multi, "Delete me.", true, true);
    assert_whole_block_mark_compare(rev_multi, orig_multi, "Delete me.", false, false);

    // Test empty paragraph deletion and insertion (len == 0, where only mark carries the revision)
    let orig_empty = "Before.\n\nAfter.";
    let rev_empty = "Before.\nAfter.";
    assert_whole_block_mark_compare(orig_empty, rev_empty, "", true, false);
    assert_whole_block_mark_compare(rev_empty, orig_empty, "", false, false);
}

/// Issue #6899: when the revised document's paragraph mark already carries another author's
/// pending deletion, a whole-paragraph insertion by compare must not leave the mark with both
/// `ins` and `del` — on accept the deletion branch would remove the inserted paragraph (or join
/// it away), losing the inserted break. The revised clone's mark keeps only the compare's `ins`.
#[test]
fn compare_inserted_paragraph_mark_drops_a_foreign_del() {
    use wordcraft_doc::{Revision, RevisionKind};
    let mut rev = Document::from_text("Keep start.\nNew line.\nKeep end.");
    rev.revisions.push(Revision { kind: RevisionKind::Delete, author: "Other".into(), date: String::new(), date_utc: None, move_name: None });
    if let Some(Block::Para(p)) = rev.body.get_mut(1).map(Arc::make_mut) {
        p.mark.del = Some(0);
    }
    let path = std::env::temp_dir().join(format!("wc-compare-6899-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();
    let check = crate::io::open_path(&path).unwrap();
    assert!(check.body[1].as_para().unwrap().mark.del.is_some(), "the foreign del must survive the docx round-trip, or this test proves nothing");

    let mut s = Session::new(Document::from_text("Keep start.\nKeep end."));
    s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    let ins = s.doc.body[1].as_para().expect("block 1 is the inserted paragraph");
    assert!(ins.mark.ins.is_some(), "compare marks the whole inserted paragraph's mark");
    assert!(ins.mark.del.is_none(), "the foreign del does not sit next to the compare's ins");
    // Accepting keeps the inserted paragraph break: the text reads as the revised document's.
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Keep start.\nNew line.\nKeep end.");
}

/// Issue #6899, inside a table: `mark_block` recurses into cells, so a paragraph mark there gets
/// the same treatment — a foreign `del` does not sit next to the compare's `ins`.
#[test]
fn compare_inserted_table_cell_paragraph_mark_drops_a_foreign_del() {
    use wordcraft_doc::{Revision, RevisionKind, Table};
    let mut rev = Document::from_text("Keep start.\nKeep end.");
    rev.revisions.push(Revision { kind: RevisionKind::Delete, author: "Other".into(), date: String::new(), date_utc: None, move_name: None });
    let mut t = Table::new(1, 1, 200.0);
    if let Some(c) = t.rows.first_mut().and_then(|r| r.cells.first_mut())
        && let Some(Block::Para(p)) = c.blocks.first_mut().map(Arc::make_mut)
    {
        p.mark.del = Some(0);
    }
    rev.body.insert(1, Arc::new(Block::Table(t)));
    let path = std::env::temp_dir().join(format!("wc-compare-6899-table-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();
    let check = crate::io::open_path(&path).unwrap();
    let cell_marked = check.body.iter().any(|b| match &**b {
        Block::Table(t) => {
            t.rows.iter().flat_map(|r| r.cells.iter()).flat_map(|c| c.blocks.iter()).any(|b| b.as_para().is_some_and(|p| p.mark.del.is_some()))
        }
        _ => false,
    });
    assert!(cell_marked, "the cell paragraph's foreign del must survive the docx round-trip, or this test proves nothing");

    let mut s = Session::new(Document::from_text("Keep start.\nKeep end."));
    s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);
    let Some(Block::Table(t)) = s.doc.body.get(1).map(|b| &**b) else { panic!("block 1 is the inserted table") };
    let cell_para = t.rows[0].cells[0].blocks[0].as_para().expect("the cell paragraph");
    assert!(cell_para.mark.ins.is_some(), "compare marks the inserted cell paragraph's mark");
    assert!(cell_para.mark.del.is_none(), "the foreign del does not sit next to the compare's ins");
    s.run("review.acceptAll", &json!({})).unwrap();
    assert!(matches!(s.doc.body.get(1).map(|b| &**b), Some(Block::Table(_))), "accepting keeps the inserted table");
}

#[test]
fn macros_record_and_run() {
    let mut s = Session::new(Document::new());
    s.run("tools.recordMacro", &json!({"name": "hi"})).unwrap();
    s.run("text.insert", &json!({"text": "Hi "})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("tools.recordMacro", &json!({})).unwrap();
    s.run("tools.macros", &json!({"run": "hi"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hi Hi ");
    s.run("edit.repeat", &json!({})).unwrap();
}

#[test]
fn autocorrect_on_space() {
    let mut s = Session::new(Document::new());
    for t in ["teh", " ", "Teh", " ", "(c)", " "] {
        s.run("text.insert", &json!({"text": t})).unwrap();
    }
    // The first word of a sentence is capitalised too.
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The The © ");
}

#[test]
fn protection_blocks_edits() {
    let mut s = Session::new(Document::from_text("locked"));
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    assert!(s.run("text.insert", &json!({"text": "x"})).is_err());
    // The "none" mode is the shorthand for stopping the protection, and it doesn't stop a
    // protected document: only the explicit stop does (#1327 follow-up).
    assert!(s.run("review.restrict", &json!({"mode": "none"})).is_err());
    assert!(s.run("text.insert", &json!({"text": "x"})).is_err());
    s.run("review.restrict", &json!({"stop": true})).unwrap();
    assert!(s.run("text.insert", &json!({"text": "x"})).is_ok());
}

#[test]
fn accessibility_and_quick_parts() {
    let mut s = Session::new(crate::sample::sample_document());
    let r = s.run("file.accessibility", &json!({})).unwrap();
    assert!(r["issues"].is_array());
    s.run("select.text", &json!({"text": "Membership"})).unwrap();
    s.run("insert.quickParts", &json!({"save": "m"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.quickParts", &json!({"insert": "m"})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).ends_with("Membership"));
}

/// #407 Language: the selection's language and "do not check", the default language and
/// the detect preference; a bad tag is refused.
#[test]
fn proofing_language_options() {
    let mut s = Session::new(Document::from_text("Bonjour"));
    s.run("select.all", &json!({})).unwrap();
    s.run("review.language", &json!({"lang": "fr-FR", "noProof": true, "detect": false})).unwrap();
    let rc = s.doc.para_at(&Pos::body(0, 1)).map(|p| p.props_at(1).clone()).unwrap();
    assert_eq!((rc.lang.as_deref(), rc.no_proof), (Some("fr-FR"), Some(true)));
    assert!(!s.prefs.detect_language);
    s.run("review.language", &json!({"lang": "de-DE", "default": true})).unwrap();
    assert_eq!(s.doc.styles.default_chr.lang.as_deref(), Some("de-DE"));
    assert!(s.run("review.language", &json!({"lang": "<script>"})).is_err());
}

/// #2242: `insert.spreadsheet` fills a table from `values`, with a repeating header and a style.
#[test]
fn spreadsheet_takes_values_header_and_style() {
    let mut s = Session::new(Document::from_text(""));
    s.run(
        "insert.spreadsheet",
        &json!({"values": [["Month", "Cases"], ["Jan", 12], ["Feb", null], ["Mar", true]], "header": true, "style": "TableGrid"}),
    )
    .unwrap();
    let Some(Block::Table(t)) = s.doc.body.iter().map(|b| &**b).find(|b| matches!(b, Block::Table(_))) else { panic!("no table") };
    assert_eq!((t.rows.len(), t.rows[0].cells.len()), (4, 2));
    assert!(t.rows[0].props.header && !t.rows[1].props.header);
    assert_eq!(t.rows[1].cells[1].blocks[0].as_para().unwrap().text, "12");
    assert_eq!(t.rows[2].cells[1].blocks[0].as_para().unwrap().text, "");
    assert_eq!(t.rows[3].cells[1].blocks[0].as_para().unwrap().text, "true");
    assert_eq!(t.props.style.as_deref(), Some("TableGrid"));
}

/// An explicit `values: null` is a parameter error, not the legacy CSV sample table: the document
/// and the undo history stay as they were. Only an absent `values` falls back to `csv`.
#[test]
fn spreadsheet_rejects_an_explicit_null_values_without_changing_anything() {
    let mut s = Session::new(Document::from_text("keep"));
    let depth = s.undo_depth();
    for args in [json!({"values": null}), json!({"values": null, "csv": "a,b\n1,2"})] {
        assert!(s.run("insert.spreadsheet", &args).is_err(), "{args}");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "keep");
        assert!(!s.doc.body.iter().any(|b| matches!(&**b, Block::Table(_))));
        assert_eq!(s.undo_depth(), depth, "{args}: no undo step");
    }
    s.run("insert.spreadsheet", &json!({"csv": "a,b\n1,2"})).unwrap();
    let Some(Block::Table(t)) = s.doc.body.iter().map(|b| &**b).find(|b| matches!(b, Block::Table(_))) else { panic!("no table") };
    assert_eq!((t.rows.len(), t.rows[0].cells.len()), (2, 2), "an absent `values` still takes the csv");
}

/// #2242: malformed `values` is an error, never a panic, and leaves the document alone.
#[test]
fn spreadsheet_rejects_hostile_values() {
    let wide: Vec<Value> = (0..64).map(|i| json!(i)).collect();
    let many: Vec<Value> = (0..1001).map(|_| json!(["x"])).collect();
    for bad in [json!("x"), json!(5), json!([]), json!(["a"]), json!([["a", "b"], ["c"]]), json!([wide]), json!(many), json!([[]])] {
        let mut s = Session::new(Document::from_text("keep"));
        assert!(s.run("insert.spreadsheet", &json!({"values": bad})).is_err(), "{bad}");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "keep");
        assert!(!s.doc.body.iter().any(|b| matches!(&**b, Block::Table(_))));
    }
    for cell in [json!({"a": 1}), json!([1])] {
        let mut s = Session::new(Document::from_text("keep"));
        let err = s.run("insert.spreadsheet", &json!({"values": [["keep"], [cell]]})).unwrap_err();
        assert!(
            matches!(err, CmdError::Params(ref message) if message == "`values` row 2 holds a cell that is not text, a number, a boolean or null"),
            "{err}"
        );
        assert_eq!(s.doc.plain_text(StoryRef::Body), "keep");
        assert!(!s.doc.body.iter().any(|b| matches!(&**b, Block::Table(_))));
    }
}

/// A CSV too wide or too long for a table is refused, not cut.
#[test]
fn insert_spreadsheet_refuses_a_csv_a_table_cannot_hold() {
    use crate::cmd::insert::MAX_TABLE_ROWS;
    use wordcraft_doc::table::MAX_COLS;
    let mut s = Session::new(Document::new());
    // Wider than a table's columns.
    let wide = format!("{}\nvalue", "c,".repeat(MAX_COLS));
    let e = s.run("insert.spreadsheet", &json!({"csv": wide})).unwrap_err();
    assert!(e.to_string().contains(&format!("{MAX_COLS} columns")), "{e}");
    // Longer than a table's rows: the records above the limit would be lost quietly.
    let long = format!("value\n{}", "value\n".repeat(MAX_TABLE_ROWS));
    let e = s.run("insert.spreadsheet", &json!({"csv": long})).unwrap_err();
    assert!(e.to_string().contains(&format!("{MAX_TABLE_ROWS} rows")), "{e}");
    // A table's own width and length are fine.
    let ok = format!("{}\nvalue", "c,".repeat(MAX_COLS - 1));
    s.run("insert.spreadsheet", &json!({"csv": ok})).unwrap();
    let ok = "value\n".repeat(MAX_TABLE_ROWS);
    s.run("insert.spreadsheet", &json!({"csv": ok})).unwrap();
}

/// The inspector's removals delete straight from the document, so they aren't tracked: on a
/// document that tracks changes the text would go with no revision to show for it, and the
/// revision trail would be broken behind the user's back. The removal is refused instead,
/// and the document is left as it was.

#[test]
fn inspect_removals_are_refused_while_the_document_tracks_changes() {
    let mut s = Session::new(Document::from_text("Visible text.\nHidden text."));
    s.run("select.text", &json!({"text": "Hidden"})).unwrap();
    s.run("format.hidden", &json!({"value": true})).unwrap();
    // Tracking without Restrict Editing isolates the Inspector guard from the protected
    // document check added separately in #3285.
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    assert!(s.doc.settings.track_changes, "the document doesn't track changes");
    let before = s.doc.clone();
    let err = s.run("file.inspect", &json!({"remove": ["hidden"]})).unwrap_err();
    assert!(matches!(err, CmdError::Disabled(_)), "{err}");
    assert_eq!(s.doc, before, "the document changed despite the refusal");
    // Reading the document stays allowed.
    let found = s.run("file.inspect", &json!({})).unwrap();
    assert_eq!(found["found"]["hiddenText"], true, "{found}");
}

/// A document that doesn't track changes is inspected as before: the hidden text goes.
#[test]
fn inspect_removals_work_when_the_document_does_not_track_changes() {
    let mut s = Session::new(Document::from_text("Visible text.\nHidden text."));
    s.run("select.text", &json!({"text": "Hidden"})).unwrap();
    s.run("format.hidden", &json!({"value": true})).unwrap();
    assert!(!s.doc.settings.track_changes);
    let out = s.run("file.inspect", &json!({"remove": ["hidden"]})).unwrap();
    assert_eq!(out["residual"], json!([]), "{out}");
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(!text.contains("Hidden"), "the hidden text is still there: {text}");
    assert!(text.contains("Visible text."), "{text}");
}

/// Helper that creates a session with a body paragraph and an attached footnote or endnote.
fn session_with_note(body: &str, note_text: &str, endnote: bool) -> Session {
    let mut s = Session::new(Document::from_text(body));
    s.run("select.all", &json!({})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    let cmd = if endnote { "references.endnote" } else { "references.footnote" };
    s.run(cmd, &json!({"text": note_text})).unwrap();
    s
}

/// #5842: Compare diffs footnote content between the original and revised documents,
/// tracking word deletions and insertions inside the footnote story without marking
/// the unchanged body reference as replaced.
#[test]
fn compare_diffs_footnote_text_changes() {
    let orig = session_with_note("Body paragraph.", "original note text", false);
    let rev = session_with_note("Body paragraph.", "revised note text", false);
    let rev_path = std::env::temp_dir().join(format!("wc-rev-fn-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= 1, "footnote changes count: {r}");
    // The body reference is unchanged.
    let p = s.doc.body[0].as_para().unwrap();
    assert!(p.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none()));

    // The footnote story holds the tracked changes.
    let fn_part = s.doc.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Footnote).unwrap();
    let fn_para = fn_part.blocks[0].as_para().unwrap();
    let deleted: Vec<String> = fn_para.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| fn_para.text[r].to_string()).collect();
    let inserted: Vec<String> = fn_para.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| fn_para.text[r].to_string()).collect();
    assert!(deleted.iter().any(|s| s.contains("original")), "deleted text in note: {deleted:?}");
    assert!(inserted.iter().any(|s| s.contains("revised")), "inserted text in note: {inserted:?}");

    // Accepting all changes applies the revised footnote text.
    s.run("review.acceptAll", &json!({})).unwrap();
    let fn_part = s.doc.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Footnote).unwrap();
    assert!(fn_part.blocks[0].as_para().unwrap().plain_text().contains("revised note text"));

    // Rejecting all changes restores the original footnote text.
    let orig2 = session_with_note("Body paragraph.", "original note text", false);
    let rev2 = session_with_note("Body paragraph.", "revised note text", false);
    let rev_path2 = std::env::temp_dir().join(format!("wc-rev-fn2-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path2, &rev2.doc).unwrap();
    let mut s2 = orig2;
    s2.run("review.compare", &json!({"path": rev_path2.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path2);
    s2.run("review.rejectAll", &json!({})).unwrap();
    let fn_part2 = s2.doc.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Footnote).unwrap();
    assert!(fn_part2.blocks[0].as_para().unwrap().plain_text().contains("original note text"));
}

/// #5842: Compare records paragraph formatting changes within footnotes as `w:pPrChange`.
#[test]
fn compare_diffs_footnote_formatting_changes() {
    use wordcraft_doc::props::Align;
    let orig = session_with_note("Body paragraph.", "formatted note text", false);
    let mut rev = session_with_note("Body paragraph.", "formatted note text", false);
    // Change paragraph alignment in the revised footnote.
    let fn_id = rev.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(k, _)| *k).unwrap();
    let p = rev.doc.para_mut(StoryRef::Part(fn_id), &wordcraft_doc::Path::top(0)).unwrap();
    p.props.align = Some(Align::Center);
    let rev_path = std::env::temp_dir().join(format!("wc-rev-fnfmt-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert_eq!(r["changes"], 1, "formatting change counted: {r}");
    let fn_part = s.doc.parts.get(&fn_id).unwrap();
    let fn_para = fn_part.blocks[0].as_para().unwrap();
    assert!(fn_para.props.fmt_change.is_some(), "footnote paragraph has pPrChange");
    assert_eq!(fn_para.props.align, Some(Align::Center));

    // Rejecting restores original paragraph alignment.
    s.run("review.rejectAll", &json!({})).unwrap();
    let fn_part = s.doc.parts.get(&fn_id).unwrap();
    let fn_para = fn_part.blocks[0].as_para().unwrap();
    assert!(fn_para.props.fmt_change.is_none());
    assert_eq!(fn_para.props.align, None);
}

/// #5842: Compare diffs endnote stories identically to footnotes, tracking edits in endnotes.
#[test]
fn compare_diffs_endnotes() {
    let orig = session_with_note("Body paragraph.", "original endnote", true);
    let rev = session_with_note("Body paragraph.", "revised endnote", true);
    let rev_path = std::env::temp_dir().join(format!("wc-rev-en-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= 1, "endnote changes counted: {r}");
    let en_part = s.doc.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Endnote).unwrap();
    let en_para = en_part.blocks[0].as_para().unwrap();
    assert!(en_para.runs.iter().any(|r| r.props.del.is_some() || r.props.ins.is_some()));

    s.run("review.acceptAll", &json!({})).unwrap();
    let en_part = s.doc.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Endnote).unwrap();
    assert!(en_part.blocks[0].as_para().unwrap().plain_text().contains("revised endnote"));
}

/// #5842: When `footnotes` is explicitly false, footnote diffing is skipped and footnotes are
/// carried over verbatim from the original document, and `footnotes` is not in `notHonoured`.
#[test]
fn compare_honours_footnotes_option_disabled() {
    let orig = session_with_note("Body paragraph.", "original note", false);
    let rev = session_with_note("Body paragraph.", "revised note", false);
    let rev_path = std::env::temp_dir().join(format!("wc-rev-fndis-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "footnotes": false})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert_eq!(r["changes"], 0, "no changes when footnotes option disabled");
    let not_honoured = r["notHonoured"].as_array().unwrap();
    assert!(!not_honoured.iter().any(|v| v == "footnotes"), "footnotes option is honoured: {not_honoured:?}");

    let fn_part = s.doc.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Footnote).unwrap();
    let fn_para = fn_part.blocks[0].as_para().unwrap();
    assert!(fn_para.plain_text().contains("original note"));
    assert!(fn_para.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none()));
}

/// #5842: Compare correctly handles inserted and deleted footnotes across documents,
/// tracking the deletion of the body reference and adopting newly added notes.
#[test]
fn compare_handles_inserted_and_deleted_footnotes() {
    // Original has 2 footnotes.
    let mut orig = Session::new(Document::from_text("Para one.\nPara two."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "First note."})).unwrap();
    orig.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Second note."})).unwrap();

    // Revised deletes the first footnote, keeps the second, and inserts a third.
    let mut rev = Session::new(Document::from_text("Para one.\nPara two.\nPara three."));
    rev.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Second note."})).unwrap();
    rev.run("caret.set", &json!({"pos": Pos::body(2, "Para three.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Third note."})).unwrap();

    let fn1_id = orig.doc.body[0]
        .as_para()
        .unwrap()
        .objects
        .iter()
        .find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None })
        .unwrap();
    let fn2_id = orig.doc.body[1]
        .as_para()
        .unwrap()
        .objects
        .iter()
        .find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None })
        .unwrap();

    let rev_path = std::env::temp_dir().join(format!("wc-rev-fndel-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= 1);
    // Para one has deleted footnote reference.
    let p1 = s.doc.body[0].as_para().unwrap();
    let deleted_ref = p1.runs.iter().any(|r| r.props.del.is_some());
    assert!(deleted_ref, "deleted footnote reference mark is tracked as del");

    // Para two has unchanged footnote reference.
    let p2 = s.doc.body[1].as_para().unwrap();
    let unchanged_ref = p2.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none());
    assert!(unchanged_ref, "unchanged footnote reference is retained");

    // Deleted footnote part content is marked with del.
    let fn1_part = s.doc.parts.get(&fn1_id).unwrap();
    assert!(fn1_part.blocks[0].as_para().unwrap().runs.iter().all(|r| r.props.del.is_some()), "deleted note content marked with del");

    // Unchanged footnote part content has no del or ins.
    let fn2_part = s.doc.parts.get(&fn2_id).unwrap();
    assert!(
        fn2_part.blocks[0].as_para().unwrap().runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none()),
        "unchanged note content has no tracked marks"
    );

    // Para three has inserted footnote reference, and inserted footnote part content is marked with ins.
    let p3 = s.doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.plain_text().contains("Para three")).unwrap();
    let fn3_id = p3.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).unwrap();
    let fn3_part = s.doc.parts.get(&fn3_id).unwrap();
    assert!(fn3_part.blocks[0].as_para().unwrap().runs.iter().all(|r| r.props.ins.is_some()), "inserted note content marked with ins");
}

/// #5842: When original has two footnotes (note 1 and note 2), and revised deletes note 1
/// and lightly edits note 2, note 2 must be paired with note 2 (not note 1).
/// Paragraph 2 retains its unchanged footnote reference, and note 2 content diffs cleanly.
#[test]
fn compare_pairs_notes_across_deletion_and_edit() {
    let mut orig = Session::new(Document::from_text("Para one.\nPara two."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "First footnote content."})).unwrap();
    orig.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Second footnote content."})).unwrap();

    // Revised deletes footnote 1 from Para one and lightly edits footnote 2 in Para two.
    let mut rev = Session::new(Document::from_text("Para one.\nPara two."));
    rev.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Second footnote content revised."})).unwrap();

    let rev_path = std::env::temp_dir().join(format!("wc-rev-fnpair-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= 1);

    // Para one: footnote reference was deleted.
    let p1 = s.doc.body[0].as_para().unwrap();
    let p1_has_del_ref = p1.runs.iter().any(|r| r.props.del.is_some());
    assert!(p1_has_del_ref, "Para one footnote reference is tracked as deleted");

    // Para two: footnote reference to Note 2 must be retained without deletion/insertion markup!
    let p2 = s.doc.body[1].as_para().unwrap();
    let p2_ref_clean = p2.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none());
    assert!(p2_ref_clean, "Para two retains footnote reference cleanly without del/ins markup");

    // Note 2 part: must contain the edit ("revised" inserted), rather than note 1 being rewritten.
    let fn2_id = p2.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).unwrap();
    let fn2_part = s.doc.parts.get(&fn2_id).unwrap();
    let fn2_text = fn2_part.blocks[0].as_para().unwrap().plain_text();
    assert!(fn2_text.contains("Second footnote content"), "Note 2 content retained: {fn2_text}");
    let has_ins = fn2_part.blocks[0].as_para().unwrap().runs.iter().any(|r| r.props.ins.is_some());
    assert!(has_ins, "Note 2 tracks insertion of revised text");
}

/// #5842: DOCX roundtrip preserves footnote tracked revisions (`w:ins`, `w:del`) produced by compare.
#[test]
fn compare_footnote_docx_roundtrip() {
    let orig = session_with_note("Body sentence.", "alpha note content", false);
    let rev = session_with_note("Body sentence.", "beta note content", false);
    let orig_path = std::env::temp_dir().join(format!("wc-orig-rt-{}.docx", std::process::id()));
    let rev_path = std::env::temp_dir().join(format!("wc-rev-rt-{}.docx", std::process::id()));
    let out_path = std::env::temp_dir().join(format!("wc-out-rt-{}.docx", std::process::id()));

    crate::io::save_path(&orig_path, &orig.doc).unwrap();
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = Session::new(Document::new());
    s.run(
        "review.compare",
        &json!({
            "original": orig_path.to_string_lossy(),
            "path": rev_path.to_string_lossy()
        }),
    )
    .unwrap();

    crate::io::save_path(&out_path, &s.doc).unwrap();
    let loaded = crate::io::open_path(&out_path).unwrap();

    let _ = std::fs::remove_file(&orig_path);
    let _ = std::fs::remove_file(&rev_path);
    let _ = std::fs::remove_file(&out_path);

    let fn_part = loaded.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Footnote).unwrap();
    let fn_para = fn_part.blocks[0].as_para().unwrap();
    assert!(fn_para.runs.iter().any(|r| r.props.del.is_some()), "del preserved in docx footnotes.xml");
    assert!(fn_para.runs.iter().any(|r| r.props.ins.is_some()), "ins preserved in docx footnotes.xml");
}

/// #5842: Verifies that `lcs_len` returns genuine in-order common subsequences even when
/// the comparison cell budget is exhausted (`budget = 0`), without allocating DP tables.
#[test]
fn lcs_len_exhausted_budget_bounded_fallback() {
    let mut zero_budget = 0u64;

    // 1. Identical slices: matches completely via prefix/suffix.
    let identical_a = vec!["alpha", "beta", "gamma", "delta"];
    let identical_b = vec!["alpha", "beta", "gamma", "delta"];
    assert_eq!(super::lcs_len(&identical_a, &identical_b, &mut zero_budget), 4);
    assert_eq!(zero_budget, 0);

    // 2. Single word substitution in middle: prefix and suffix match surrounding tokens.
    let mid_a = vec!["start", "word_a", "middle", "end"];
    let mid_b = vec!["start", "word_b", "middle", "end"];
    assert_eq!(super::lcs_len(&mid_a, &mid_b, &mut zero_budget), 3);

    // 3. Edits at both ends: greedy scan matches unchanged core tokens in order.
    let core_a = vec!["head1", "core_x", "core_y", "tail1"];
    let core_b = vec!["head2", "core_x", "core_y", "tail2"];
    assert_eq!(super::lcs_len(&core_a, &core_b, &mut zero_budget), 2);

    // 4. Unrelated slices: returns 0 matches without false positives.
    let unrelated_a = vec!["apple", "banana", "cherry"];
    let unrelated_b = vec!["dog", "elephant", "fox"];
    assert_eq!(super::lcs_len(&unrelated_a, &unrelated_b, &mut zero_budget), 0);

    // 5. Normal budget debits only core DP cells, not whole sequence length.
    let mut ample_budget = 100u64;
    // Prefix 1 ("p"), suffix 1 ("s"), core 1x1 ("a" vs "b"). Cells = 1.
    let budgeted_a = vec!["p", "a", "s"];
    let budgeted_b = vec!["p", "b", "s"];
    assert_eq!(super::lcs_len(&budgeted_a, &budgeted_b, &mut ample_budget), 2);
    assert_eq!(ample_budget, 99);
}

/// #5842: When a document has many footnotes (30+) and both reference paragraphs and note
/// contents are edited, note similarity scoring falls back to bounded greedy alignment after
/// `MAX_NOTE_ALIGN_BUDGET` is exhausted, pairing all 30 corresponding notes rather than
/// treating them as whole deletions and insertions.
#[test]
fn compare_pairs_many_notes_when_budget_exhausted() {
    let note_count = 30usize;
    let mut orig_text = String::new();
    let mut rev_text = String::new();

    for i in 0..note_count {
        if i > 0 {
            orig_text.push('\n');
            rev_text.push('\n');
        }
        orig_text.push_str(&format!("Body paragraph {i} discussing original thesis topic."));
        rev_text.push_str(&format!("Body paragraph {i} discussing revised thesis subject."));
    }

    let mut orig = Session::new(Document::from_text(&orig_text));
    let mut rev = Session::new(Document::from_text(&rev_text));

    let padding = "extra reference background context terminology narrative citations archive analysis documentation ";

    for i in 0..note_count {
        let orig_para_len = orig.doc.body[i].as_para().unwrap().text.len();
        orig.run("caret.set", &json!({"pos": Pos::body(i, orig_para_len)})).unwrap();
        orig.run(
            "references.footnote",
            &json!({"text": format!("Footnote entry {i} citing detailed historical observations and background data. {padding}{padding}{padding}{padding}")}),
        )
        .unwrap();

        let rev_para_len = rev.doc.body[i].as_para().unwrap().text.len();
        rev.run("caret.set", &json!({"pos": Pos::body(i, rev_para_len)})).unwrap();
        rev.run(
            "references.footnote",
            &json!({"text": format!("Footnote entry {i} citing detailed historical commentary and background data. {padding}{padding}{padding}{padding}")}),
        )
        .unwrap();
    }

    let rev_path = std::env::temp_dir().join(format!("wc-rev-manyfn-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= note_count as u64);

    // Ensure all 30 footnotes survived as paired footnotes in the result document.
    let footnotes: Vec<_> = s.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::Footnote).collect();
    assert_eq!(footnotes.len(), note_count, "All 30 footnotes must be paired rather than deleted and re-inserted");

    // Verify every note paired with its counterpart and tracked the internal word substitution.
    for part in &footnotes {
        let para = part.blocks[0].as_para().unwrap();
        let has_ins = para.run_ranges().any(|(r, c)| c.ins.is_some() && para.text[r].contains("commentary"));
        let has_del = para.run_ranges().any(|(r, c)| c.del.is_some() && para.text[r].contains("observations"));
        assert!(has_ins, "Note tracks insertion of 'commentary': {}", para.plain_text());
        assert!(has_del, "Note tracks deletion of 'observations': {}", para.plain_text());
    }
}

/// #5842: Past `MAX_NOTE_ALIGN_RUN` an edited run of notes must still pair by identity, not by
/// position. The revised document deletes note 0 and edits every remaining note, so no note text
/// anchors a pairing and the run is too large for the similarity matrix. Every remaining note
/// must keep its own original counterpart: its body reference stays clean, its part diffs its own
/// text, and rejecting one note's revision restores that note alone.
#[test]
fn compare_pairs_notes_above_alignment_run_boundary() {
    let note_count = super::compare::MAX_NOTE_ALIGN_RUN + 1;
    let mut orig_text = String::new();
    let mut rev_text = String::new();
    for i in 0..note_count {
        if i > 0 {
            orig_text.push('\n');
            rev_text.push('\n');
        }
        orig_text.push_str(&format!("Paragraph {i} anchors a note."));
        rev_text.push_str(&format!("Paragraph {i} anchors a note."));
    }
    let mut orig = Session::new(Document::from_text(&orig_text));
    let mut rev = Session::new(Document::from_text(&rev_text));

    let mut orig_note_ids = Vec::with_capacity(note_count);
    for i in 0..note_count {
        let len = orig.doc.body[i].as_para().unwrap().text.len();
        orig.run("caret.set", &json!({"pos": Pos::body(i, len)})).unwrap();
        orig.run("references.footnote", &json!({"text": format!("note[{i}] original observation.")})).unwrap();
        let id = orig.doc.body[i]
            .as_para()
            .and_then(|p| p.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }))
            .unwrap();
        orig_note_ids.push(id);

        // The revised document keeps every paragraph but deletes note 0 and edits all others.
        if i > 0 {
            let len = rev.doc.body[i].as_para().unwrap().text.len();
            rev.run("caret.set", &json!({"pos": Pos::body(i, len)})).unwrap();
            rev.run("references.footnote", &json!({"text": format!("note[{i}] revised commentary.")})).unwrap();
        }
    }

    let rev_path = std::env::temp_dir().join(format!("wc-rev-manyfn-boundary-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    assert!(r["changes"].as_u64().unwrap() >= note_count as u64);

    // Note 0's reference is deleted and its story is fully deleted.
    let p0 = s.doc.body[0].as_para().unwrap();
    assert!(p0.runs.iter().any(|run| run.props.del.is_some()), "paragraph 0 note reference is deleted");
    let gone = s.doc.parts.get(&orig_note_ids[0]).unwrap();
    assert!(gone.blocks[0].as_para().unwrap().runs.iter().all(|run| run.props.del.is_some()), "note 0 story is fully marked deleted");

    // Every remaining paragraph keeps its own reference, and every remaining note diffs its own text.
    for (i, &note_id) in orig_note_ids.iter().enumerate().skip(1) {
        let para = s.doc.body.get(i).and_then(|b| b.as_para()).unwrap();
        assert!(para.runs.iter().all(|run| run.props.del.is_none() && run.props.ins.is_none()), "paragraph {i} note reference is unchanged");
        let part = s.doc.parts.get(&note_id).unwrap();
        let text = part.blocks[0].as_para().unwrap().plain_text();
        assert!(text.contains(&format!("note[{i}] original observation")), "note {i} keeps its own original text: {text}");
        assert!(text.contains("revised commentary"), "note {i} tracks its revised text: {text}");
        for other in [i.saturating_sub(1), i.saturating_add(1)] {
            if other != i && other < note_count {
                assert!(!text.contains(&format!("note[{other}]")), "note {i} must not carry note {other}'s text: {text}");
            }
        }
    }

    // Rejecting one note's revision restores that note and leaves its neighbours revised.
    let victim = 150usize;
    let victim_id = orig_note_ids[victim];
    let end = s.doc.parts.get(&victim_id).and_then(|p| p.blocks.first()).and_then(|b| b.as_para()).map(Paragraph::len).unwrap();
    let story = StoryRef::Part(victim_id);
    s.run(
        "select.range",
        &json!({
            "anchor": Pos::new(story, wordcraft_doc::Path::top(0), 0),
            "focus": Pos::new(story, wordcraft_doc::Path::top(0), end),
        }),
    )
    .unwrap();
    s.run("review.reject", &json!({})).unwrap();

    assert_eq!(
        s.doc.plain_text(StoryRef::Part(victim_id)).trim(),
        format!("note[{victim}] original observation."),
        "rejecting note {victim}'s revision restores its original text"
    );
    let restored = s.doc.parts.get(&victim_id).unwrap();
    assert!(
        restored.blocks[0].as_para().unwrap().runs.iter().all(|run| run.props.ins.is_none() && run.props.del.is_none()),
        "note {victim} has no tracked revisions left"
    );
    let neighbour = s.doc.parts.get(&orig_note_ids[victim + 1]).unwrap();
    let neighbour_para = neighbour.blocks[0].as_para().unwrap();
    assert!(
        neighbour_para.runs.iter().any(|run| run.props.ins.is_some()),
        "note {} keeps its own tracked revision: {}",
        victim + 1,
        neighbour_para.plain_text()
    );
    assert!(neighbour_para.plain_text().contains(&format!("note[{}]", victim + 1)));
}

/// #5842: When a paired footnote's text is edited, the note's run formatting is preserved:
/// the footnote reference mark retains `FootnoteReference`, unchanged text retains its own
/// font/style properties rather than inheriting the first run's props, and inserted words
/// take the revised run props.
#[test]
fn compare_preserves_note_run_formatting() {
    let mut orig = Session::new(Document::from_text("Body sentence."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Body sentence.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Original note content."})).unwrap();

    // Style a specific word in the original footnote as bold.
    let fn_id = orig.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    if let Some(fn_part) = orig.doc.parts.get_mut(&fn_id)
        && let Some(Block::Para(p)) = fn_part.blocks.get_mut(0).map(Arc::make_mut)
        && let Some(idx) = p.text.find("Original")
    {
        let _ = p.format(idx, idx + "Original".len(), &|c| c.bold = Some(true));
    }

    let mut rev = Session::new(Document::from_text("Body sentence."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Body sentence.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Original note updated."})).unwrap();
    let rev_fn_id = rev.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    if let Some(fn_part) = rev.doc.parts.get_mut(&rev_fn_id)
        && let Some(Block::Para(p)) = fn_part.blocks.get_mut(0).map(Arc::make_mut)
    {
        if let Some(idx) = p.text.find("Original") {
            let _ = p.format(idx, idx + "Original".len(), &|c| c.bold = Some(true));
        }
        if let Some(idx) = p.text.find("updated") {
            let _ = p.format(idx, idx + "updated".len(), &|c| c.italic = Some(true));
        }
    }

    let rev_path = std::env::temp_dir().join(format!("wc-rev-fnprops-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= 1);

    let fn_part = s.doc.parts.get(&fn_id).unwrap();
    let p = fn_part.blocks[0].as_para().unwrap();

    // Verify the footnote reference run style is still FootnoteReference.
    let ref_run = p.runs.first().unwrap();
    assert_eq!(ref_run.props.style.as_deref(), Some("FootnoteReference"));

    // Verify "Original" retained bold: true and is NOT FootnoteReference.
    let orig_idx = p.text.find("Original").unwrap();
    let orig_props = p.props_of_char(orig_idx);
    assert_eq!(orig_props.bold, Some(true), "Original retained bold");
    assert_ne!(orig_props.style.as_deref(), Some("FootnoteReference"), "Text does not inherit FootnoteReference");

    // Verify "updated" is marked ins and has italic: true from revised run.
    let upd_idx = p.text.find("updated").unwrap();
    let upd_props = p.props_of_char(upd_idx);
    assert!(upd_props.ins.is_some(), "'updated' is tracked as ins");
    assert_eq!(upd_props.italic, Some(true), "'updated' has italic: true from revised run");
}

/// #5842: When `footnotes` is false, note references in the revised body are still aligned and
/// remapped to their matching original notes, while revised-only notes are adopted without diffing
/// so every reference resolves to a valid note part for layout and DOCX save.
#[test]
fn compare_remaps_revised_note_refs_when_footnotes_false() {
    let mut orig = Session::new(Document::from_text("Para one.\nPara two."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "First footnote content."})).unwrap();
    orig.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Second footnote content."})).unwrap();

    let fn_ids: Vec<u32> = orig.doc.parts.iter().filter(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).collect();
    assert_eq!(fn_ids.len(), 2);
    let orig_fn1_id = fn_ids[0];
    let orig_fn2_id = fn_ids[1];

    let mut rev = Session::new(Document::from_text("Para two.\nPara three."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Para two.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Second footnote content."})).unwrap();
    rev.run("caret.set", &json!({"pos": Pos::body(1, "Para three.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Third footnote content."})).unwrap();

    let rev_path = std::env::temp_dir().join(format!("wc-rev-fnremapdis-{}.docx", std::process::id()));
    let out_path = std::env::temp_dir().join(format!("wc-out-fnremapdis-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "footnotes": false})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    // The surviving paragraph's footnote reference must resolve to orig_fn2_id, not note 1.
    let p2 = s.doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.plain_text().contains("Para two.")).unwrap();
    let p2_refs: Vec<u32> = p2.objects.iter().filter_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).collect();
    assert_eq!(p2_refs, vec![orig_fn2_id], "Surviving note reference was remapped to original note 2");

    // The revised-only note reference must resolve to an adopted footnote part without diff marks.
    let p3 = s.doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.plain_text().contains("Para three.")).unwrap();
    let fn3_id = p3.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).unwrap();
    assert_ne!(fn3_id, orig_fn1_id);
    assert_ne!(fn3_id, orig_fn2_id);
    let fn3_part = s.doc.parts.get(&fn3_id).expect("revised-only footnote was adopted into s.doc.parts");
    assert_eq!(fn3_part.kind, wordcraft_doc::PartKind::Footnote);
    let fn3_para = fn3_part.blocks[0].as_para().unwrap();
    assert!(fn3_para.plain_text().contains("Third footnote content."));
    assert!(
        fn3_para.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none()),
        "adopted note has no tracked ins/del marks when footnotes=false"
    );

    // DOCX roundtrip preserves both surviving and adopted notes and their reference targets.
    crate::io::save_path(&out_path, &s.doc).unwrap();
    let loaded = crate::io::open_path(&out_path).unwrap();
    let _ = std::fs::remove_file(&out_path);
    let loaded_note_text = |para_prefix: &str| -> String {
        let p = loaded.body.iter().filter_map(|b| b.as_para()).find(|p| p.plain_text().contains(para_prefix)).unwrap();
        let ref_id = p.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).unwrap();
        let part = loaded.parts.get(&ref_id).expect("reloaded footnote reference resolves to a footnote part");
        assert_eq!(part.kind, wordcraft_doc::PartKind::Footnote);
        part.blocks.iter().filter_map(|b| b.as_para()).map(Paragraph::plain_text).collect::<Vec<_>>().join("\n")
    };
    assert!(loaded_note_text("Para two.").contains("Second footnote content."), "saved DOCX keeps Para two. -> second footnote");
    assert!(loaded_note_text("Para three.").contains("Third footnote content."), "saved DOCX keeps Para three. -> third footnote");
}

/// #5842: Paired notes adopt revised text box stories before comparing blocks, so text box stories
/// exist in `s.doc.parts` under independent IDs and comparison/output use the adopted slot IDs.
#[test]
fn compare_paired_note_adopts_text_boxes_before_comparing() {
    let orig = session_with_note("Body paragraph.", "Footnote content.", false);
    let orig_fn_id = orig.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();

    let mut rev = session_with_note("Body paragraph.", "Footnote content with text box.", false);
    let rev_fn_id = rev.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();

    let tb_story_id =
        rev.doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box inside paired note.", CharProps::default()))]);
    let shape_obj = InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 50.0,
        h: 50.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(tb_story_id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    if let Some(fn_part) = rev.doc.parts.get_mut(&rev_fn_id)
        && let Some(Block::Para(p)) = fn_part.blocks.get_mut(0).map(Arc::make_mut)
    {
        let at = p.len();
        let _ = p.insert_object(at, shape_obj, &CharProps::default());
    }

    let rev_path = std::env::temp_dir().join(format!("wc-rev-paired-tb-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= 1);

    // Verify text box part from the paired note was adopted into s.doc:
    let adopted_tb = s.doc.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::TextBox);
    assert!(adopted_tb.is_some(), "Text box from paired note was adopted into s.doc");
    let adopted_text = adopted_tb.unwrap().blocks[0].as_para().unwrap().plain_text();
    assert_eq!(adopted_text, "Box inside paired note.");

    // Verify footnote blocks reference the adopted ID:
    let adopted_id = s.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).unwrap();
    let fn_part = s.doc.parts.get(&orig_fn_id).expect("original footnote part");
    let mut found_slot = false;
    for b in &fn_part.blocks {
        if let Block::Para(p) = &**b {
            for o in &p.objects {
                if let InlineObject::Shape { story: Some(id), .. } = o
                    && *id == adopted_id
                {
                    found_slot = true;
                }
            }
        }
    }
    assert!(found_slot, "Paired footnote references adopted text box ID {adopted_id}");
}

/// #5842: Notes whose text repeats must pair by reference location: deleting the first duplicate
/// leaves the surviving note with its own original identity, not the first one's.
#[test]
fn compare_pairs_duplicate_note_text_by_reference() {
    let mut orig = Session::new(Document::from_text("Para one.\nPara two."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Identical note text."})).unwrap();
    orig.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Identical note text."})).unwrap();
    let note_ids: Vec<u32> = orig
        .doc
        .body
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| p.objects.iter())
        .filter_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None })
        .collect();
    assert_eq!(note_ids.len(), 2);

    // The revised document keeps only the second paragraph and its note, word for word.
    let mut rev = Session::new(Document::from_text("Para two."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Para two.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Identical note text."})).unwrap();

    let rev_path = std::env::temp_dir().join(format!("wc-rev-dupnotes-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    let ref_ids: Vec<u32> = s
        .doc
        .body
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| p.objects.iter())
        .filter_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None })
        .collect();
    assert!(ref_ids.contains(&note_ids[1]), "the surviving reference resolves to the second note: {ref_ids:?}");
    assert_eq!(ref_ids.iter().filter(|&&id| id == note_ids[0]).count(), 1, "the first note keeps only its deleted reference");
    let kept = s.doc.parts.get(&note_ids[1]).unwrap();
    assert!(
        kept.blocks[0].as_para().unwrap().runs.iter().all(|run| run.props.ins.is_none() && run.props.del.is_none()),
        "the surviving note is unchanged"
    );
    let gone = s.doc.parts.get(&note_ids[0]).unwrap();
    assert!(gone.blocks[0].as_para().unwrap().runs.iter().all(|run| run.props.del.is_some()), "the first duplicate note is fully deleted");
}

/// #5842: Prepaired duplicate-text note anchors must bound the remaining note alignment so text
/// LCS cannot match a note across an anchor (A–E five-paragraph regression).
#[test]
fn compare_keeps_prepaired_note_anchors_as_segment_boundaries() {
    let body = "Paragraph A.\nParagraph B.\nParagraph C.\nParagraph D.\nParagraph E.";
    let mut orig = Session::new(Document::from_text(body));
    let mut rev = Session::new(Document::from_text(body));

    let orig_notes = ["Shared anchor note.", "old beta", "Shared anchor note.", "Shared anchor note.", "old epsilon"];
    let rev_notes = ["Shared anchor note.", "new beta", "Shared anchor note.", "Shared anchor note.", "old beta"];
    let mut orig_ids = Vec::with_capacity(orig_notes.len());

    for (i, (&o_text, &r_text)) in orig_notes.iter().zip(&rev_notes).enumerate() {
        let o_len = orig.doc.body[i].as_para().unwrap().text.len();
        orig.run("caret.set", &json!({"pos": Pos::body(i, o_len)})).unwrap();
        orig.run("references.footnote", &json!({"text": o_text})).unwrap();
        let o_id = orig.doc.body[i]
            .as_para()
            .and_then(|p| p.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }))
            .unwrap();
        orig_ids.push(o_id);

        let r_len = rev.doc.body[i].as_para().unwrap().text.len();
        rev.run("caret.set", &json!({"pos": Pos::body(i, r_len)})).unwrap();
        rev.run("references.footnote", &json!({"text": r_text})).unwrap();
    }

    let rev_path = std::env::temp_dir().join(format!("wc-rev-anchorseg-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    let footnotes: Vec<_> = s.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::Footnote).collect();
    assert_eq!(footnotes.len(), 5, "all five footnotes stay paired within their segments");

    for (i, &expected_id) in orig_ids.iter().enumerate() {
        let para = s.doc.body[i].as_para().unwrap();
        assert!(para.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none()), "paragraph {i} keeps its note reference cleanly");
        let ref_ids: Vec<u32> = para.objects.iter().filter_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).collect();
        assert_eq!(ref_ids, vec![expected_id], "paragraph {i} keeps its own note id");
    }

    let note_b = s.doc.parts.get(&orig_ids[1]).unwrap().blocks[0].as_para().unwrap();
    assert!(note_b.run_ranges().any(|(r, c)| c.del.is_some() && note_b.text[r].contains("old")), "note B deletes 'old': {}", note_b.plain_text());
    assert!(note_b.run_ranges().any(|(r, c)| c.ins.is_some() && note_b.text[r].contains("new")), "note B inserts 'new': {}", note_b.plain_text());

    let note_e = s.doc.parts.get(&orig_ids[4]).unwrap().blocks[0].as_para().unwrap();
    assert!(
        note_e.run_ranges().any(|(r, c)| c.del.is_some() && note_e.text[r].contains("epsilon")),
        "note E deletes 'epsilon': {}",
        note_e.plain_text()
    );
    assert!(note_e.run_ranges().any(|(r, c)| c.ins.is_some() && note_e.text[r].contains("beta")), "note E inserts 'beta': {}", note_e.plain_text());
}

/// #5842: Duplicate-text notes referenced in the same paragraph must use inline reference context
/// so deleting the first reference preserves the surviving second note's identity (both when the
/// surrounding text stays and when the first clause is also deleted).
#[test]
fn compare_pairs_duplicate_note_text_in_same_paragraph_by_inline_context() {
    for (label, rev_body, rev_caret) in [
        ("ref-only-deleted", "First claim. Second claim.", "First claim. Second claim".len()),
        ("clause-and-ref-deleted", "Second claim.", "Second claim".len()),
    ] {
        let mut orig = Session::new(Document::from_text("First claim. Second claim."));
        orig.run("caret.set", &json!({"pos": Pos::body(0, "First claim".len())})).unwrap();
        orig.run("references.footnote", &json!({"text": "Identical note text."})).unwrap();
        let second_pos = "First claim".len() + wordcraft_doc::para::OBJ.len_utf8() + ". Second claim".len();
        orig.run("caret.set", &json!({"pos": Pos::body(0, second_pos)})).unwrap();
        orig.run("references.footnote", &json!({"text": "Identical note text."})).unwrap();

        let note_ids: Vec<u32> = orig.doc.body[0]
            .as_para()
            .unwrap()
            .objects
            .iter()
            .filter_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None })
            .collect();
        assert_eq!(note_ids.len(), 2, "{label}: expected 2 original notes");

        // Make the first original note bold so a wrong pairing also leaks a formatting revision.
        if let Some(part) = orig.doc.parts.get_mut(&note_ids[0])
            && let Some(Block::Para(p)) = part.blocks.first_mut().map(Arc::make_mut)
        {
            let len = p.len();
            let _ = p.format(0, len, &|c| c.bold = Some(true));
        }

        let mut rev = Session::new(Document::from_text(rev_body));
        rev.run("caret.set", &json!({"pos": Pos::body(0, rev_caret)})).unwrap();
        rev.run("references.footnote", &json!({"text": "Identical note text."})).unwrap();

        let rev_path = std::env::temp_dir().join(format!("wc-rev-samepara-{label}-{}.docx", std::process::id()));
        crate::io::save_path(&rev_path, &rev.doc).unwrap();

        let mut s = orig;
        let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
        let _ = std::fs::remove_file(&rev_path);

        let p = s.doc.body[0].as_para().unwrap();
        let surviving_refs: Vec<u32> =
            p.objects.iter().filter_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).collect();
        assert_eq!(surviving_refs, vec![note_ids[0], note_ids[1]], "{label}: both original note refs stay in order");

        let ref_statuses: Vec<(u32, bool, bool)> = p
            .run_ranges()
            .filter_map(|(r, c)| {
                let slice = &p.text[r.clone()];
                if !slice.contains(wordcraft_doc::para::OBJ) {
                    return None;
                }
                let mut obj_k = 0usize;
                for (off, ch) in p.text.char_indices() {
                    if ch == wordcraft_doc::para::OBJ {
                        if r.contains(&off)
                            && let Some(InlineObject::NoteRef { id, .. }) = p.objects.get(obj_k)
                        {
                            return Some((*id, c.del.is_some(), c.ins.is_some()));
                        }
                        obj_k += 1;
                    }
                }
                None
            })
            .collect();
        assert_eq!(
            ref_statuses,
            vec![(note_ids[0], true, false), (note_ids[1], false, false)],
            "{label}: first note ref is deleted and second note ref stays clean"
        );

        let kept = s.doc.parts.get(&note_ids[1]).unwrap().blocks[0].as_para().unwrap();
        assert!(
            kept.runs.iter().all(|run| run.props.ins.is_none() && run.props.del.is_none() && run.props.fmt_change.is_none()),
            "{label}: surviving second note is unchanged"
        );
        let gone = s.doc.parts.get(&note_ids[0]).unwrap().blocks[0].as_para().unwrap();
        assert!(gone.runs.iter().all(|run| run.props.del.is_some()), "{label}: deleted first note is marked deleted");
    }
}

/// #5842: Moving a footnote reference within a paragraph whose plain text did not change must
/// still route through tracked diffing so Reject All restores the original reference offset.
#[test]
fn compare_tracks_moved_note_reference_in_unchanged_paragraph() {
    let ref_prefix = |doc: &Document| -> String {
        let p = doc.body[0].as_para().unwrap();
        let mut out = String::new();
        let mut obj_k = 0usize;
        for c in p.text.chars() {
            if c == wordcraft_doc::para::OBJ {
                if let Some(InlineObject::NoteRef { .. }) = p.objects.get(obj_k) {
                    return out;
                }
                obj_k += 1;
            } else {
                out.push(c);
            }
        }
        panic!("missing NoteRef in paragraph: {:?}", p.text);
    };

    let mut orig = Session::new(Document::from_text("Alpha. Beta."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Alpha".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Shared note."})).unwrap();

    let mut rev = Session::new(Document::from_text("Alpha. Beta."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Alpha. Beta".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Shared note."})).unwrap();

    let rev_path = std::env::temp_dir().join(format!("wc-rev-moveref-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    assert!(r["changes"].as_u64().unwrap() >= 1, "moved note ref counts as a change: {r}");
    let p = s.doc.body[0].as_para().unwrap();
    assert!(p.runs.iter().any(|run| run.props.del.is_some()), "original reference position is tracked as deleted");
    assert!(p.runs.iter().any(|run| run.props.ins.is_some()), "revised reference position is tracked as inserted");

    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(ref_prefix(&s.doc), "Alpha", "Reject All restores original note reference position");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Alpha. Beta.");

    let mut orig2 = Session::new(Document::from_text("Alpha. Beta."));
    orig2.run("caret.set", &json!({"pos": Pos::body(0, "Alpha".len())})).unwrap();
    orig2.run("references.footnote", &json!({"text": "Shared note."})).unwrap();
    orig2.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    orig2.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(ref_prefix(&orig2.doc), "Alpha. Beta", "Accept All keeps revised note reference position");
    assert_eq!(orig2.doc.plain_text(StoryRef::Body), "Alpha. Beta.");
}

/// #5842: Revised-only note references nested at `MAX_TABLE_DEPTH` must still be remapped when
/// their source ID collides with an original note ID.
#[test]
fn compare_remaps_note_reference_at_max_table_depth() {
    fn find_deep_para(blocks: &[Arc<Block>], depth: usize, target_depth: usize) -> Option<&Paragraph> {
        for b in blocks {
            match &**b {
                Block::Para(p) if depth == target_depth => return Some(p),
                Block::Para(_) => {}
                Block::Table(t) => {
                    for c in t.rows.iter().flat_map(|r| r.cells.iter()) {
                        if let Some(p) = find_deep_para(&c.blocks, depth + 1, target_depth) {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }

    let mut orig = Session::new(Document::from_text("Orig."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Orig.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Alpha footnote."})).unwrap();
    let orig_fn_id = orig.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();

    let mut rev = Session::new(Document::from_text("Orig."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Orig.".len())})).unwrap();
    for _ in 0..wordcraft_doc::table::MAX_TABLE_DEPTH {
        rev.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
    }
    assert_eq!(rev.sel.focus.path.depth(), wordcraft_doc::table::MAX_TABLE_DEPTH);
    rev.run("text.insert", &json!({"text": "Deep cell."})).unwrap();
    rev.run("references.footnote", &json!({"text": "Gamma entry inside deepest cell."})).unwrap();

    let rev_path = std::env::temp_dir().join(format!("wc-rev-deeptbl-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    let deep_para = find_deep_para(&s.doc.body, 0, wordcraft_doc::table::MAX_TABLE_DEPTH).expect("deepest cell paragraph exists");
    assert!(deep_para.plain_text().contains("Deep cell."));
    let remapped_id = deep_para.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).unwrap();
    assert_ne!(remapped_id, orig_fn_id, "deepest table cell note reference must be remapped off original note ID");
    let adopted_part = s.doc.parts.get(&remapped_id).expect("remapped note ID resolves to adopted note part");
    assert!(adopted_part.blocks[0].as_para().unwrap().plain_text().contains("Gamma entry inside deepest cell."));
    assert!(s.doc.parts.get(&orig_fn_id).unwrap().blocks[0].as_para().unwrap().plain_text().contains("Alpha footnote."));
}

/// #5842: Multiple edited notes in the same unchanged paragraph use inline reference context to
/// break ties rather than pairing with a later added note.
#[test]
fn compare_breaks_same_paragraph_note_tie_by_inline_context() {
    let mut orig = Session::new(Document::from_text("Alpha. Beta."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Alpha".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Mercury note."})).unwrap();
    let orig_fn_id = orig.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();

    let mut rev = Session::new(Document::from_text("Alpha. Beta."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Alpha".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Venus note."})).unwrap();
    let second_pos = "Alpha".len() + wordcraft_doc::para::OBJ.len_utf8() + ". Beta".len();
    rev.run("caret.set", &json!({"pos": Pos::body(0, second_pos)})).unwrap();
    rev.run("references.footnote", &json!({"text": "Saturn note."})).unwrap();

    let rev_path = std::env::temp_dir().join(format!("wc-rev-sametie-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    let paired_text = s.doc.parts.get(&orig_fn_id).unwrap().blocks[0].as_para().unwrap().plain_text();
    assert!(paired_text.contains("Venus"), "original note pairs with Venus at Alpha: {paired_text}");
    assert!(!paired_text.contains("Saturn"), "original note must not pair with Saturn at Beta: {paired_text}");

    let footnotes: Vec<_> = s.doc.parts.iter().filter(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).collect();
    assert_eq!(footnotes.len(), 2);
    let inserted = footnotes.into_iter().find(|&(&id, _)| id != orig_fn_id).unwrap().1;
    let inserted_para = inserted.blocks[0].as_para().unwrap();
    assert!(inserted_para.plain_text().contains("Saturn note."));
    assert!(inserted_para.runs.iter().all(|r| r.props.ins.is_some()));
}

/// #5842: Past `MAX_NOTE_ALIGN_RUN`, unique unchanged reference paragraphs anchor edited notes even
/// when an inserted leading paragraph shifts every block index.
#[test]
fn compare_anchors_unique_note_paragraphs_past_run_limit_when_shifted() {
    let note_count = super::compare::MAX_NOTE_ALIGN_RUN + 1;
    let mut orig_text = String::new();
    let mut rev_text = String::from("Inserted intro paragraph.");
    for i in 0..note_count {
        if i > 0 {
            orig_text.push('\n');
        }
        orig_text.push_str(&format!("Unique anchor {i}."));
        rev_text.push_str(&format!("\nUnique anchor {i}."));
    }
    let mut orig = Session::new(Document::from_text(&orig_text));
    let mut rev = Session::new(Document::from_text(&rev_text));

    let mut orig_note_ids = Vec::with_capacity(note_count);
    for i in 0..note_count {
        let o_len = orig.doc.body[i].as_para().unwrap().text.len();
        orig.run("caret.set", &json!({"pos": Pos::body(i, o_len)})).unwrap();
        orig.run("references.footnote", &json!({"text": format!("note[{i}] original text.")})).unwrap();
        let id = orig.doc.body[i]
            .as_para()
            .and_then(|p| p.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }))
            .unwrap();
        orig_note_ids.push(id);

        let r_len = rev.doc.body[i + 1].as_para().unwrap().text.len();
        rev.run("caret.set", &json!({"pos": Pos::body(i + 1, r_len)})).unwrap();
        rev.run("references.footnote", &json!({"text": format!("note[{i}] revised text.")})).unwrap();
    }

    let rev_path = std::env::temp_dir().join(format!("wc-rev-shiftedanchor-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    let footnotes: Vec<_> = s.doc.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::Footnote).collect();
    assert_eq!(footnotes.len(), note_count, "all {note_count} shifted notes remain paired");
    for (i, &note_id) in orig_note_ids.iter().enumerate() {
        let para = s.doc.parts.get(&note_id).unwrap().blocks[0].as_para().unwrap();
        assert!(para.run_ranges().any(|(r, c)| c.del.is_some() && para.text[r].contains("original")), "note {i} tracks del");
        assert!(para.run_ranges().any(|(r, c)| c.ins.is_some() && para.text[r].contains("revised")), "note {i} tracks ins");
    }
}

/// #5842: Source revision indices on revised note blocks are stripped before adoption or comparison
/// so foreign revision IDs never alias Compare's own revision table.
#[test]
fn compare_strips_source_revisions_from_adopted_notes() {
    let mut orig = Session::new(Document::from_text("Para one.\nPara two."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Unchanged note."})).unwrap();
    let orig_fn_id = orig.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();

    let mut rev = Session::new(Document::from_text("Para one.\nPara two."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Unchanged note."})).unwrap();
    rev.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Inserted note."})).unwrap();

    rev.doc.revisions.push(wordcraft_doc::Revision {
        kind: RevisionKind::Delete,
        author: "Other".into(),
        date: "2026-01-01T00:00:00Z".into(),
        move_name: None,
        date_utc: None,
    });
    for part in rev.doc.parts.values_mut() {
        if part.kind == wordcraft_doc::PartKind::Footnote
            && let Some(Block::Para(p)) = part.blocks.first_mut().map(Arc::make_mut)
            && let Some(r) = p.runs.last_mut()
        {
            r.props.del = Some(0);
        }
    }

    let rev_path = std::env::temp_dir().join(format!("wc-rev-srcrevs-{}.docx", std::process::id()));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();

    let mut s = orig;
    let _ = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    let paired_para = s.doc.parts.get(&orig_fn_id).unwrap().blocks[0].as_para().unwrap();
    assert!(
        paired_para.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none() && r.props.fmt_change.is_none()),
        "paired unchanged note does not inherit revised source revision indices"
    );

    let inserted_part = s.doc.parts.iter().find(|&(&id, p)| id != orig_fn_id && p.kind == wordcraft_doc::PartKind::Footnote).unwrap().1;
    let inserted_para = inserted_part.blocks[0].as_para().unwrap();
    assert!(inserted_para.runs.iter().all(|r| r.props.del.is_none()), "adopted inserted note has no leaked del index");
    assert!(inserted_para.runs.iter().all(|r| r.props.ins.is_some()), "adopted inserted note carries Compare's ins mark");
}

/// #5842: Adopting or comparing revised note blocks copies and remaps media referenced directly
/// and inside nested text-box stories, preserving distinct images under colliding source keys
/// across DOCX save and reopen.
#[test]
fn compare_adopts_and_remaps_note_media_across_docx_roundtrip() {
    let solid_png = |rgba: [u8; 4]| {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
        wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap()
    };
    let red_png = solid_png([220, 20, 20, 255]);
    let blue_png = solid_png([20, 40, 220, 255]);
    let green_png = solid_png([20, 180, 40, 255]);

    let image_obj = |key: &str| InlineObject::Image {
        media: key.into(),
        w: 24.0,
        h: 24.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    let tb_obj = |story_id: u32| InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 50.0,
        h: 50.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(story_id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let append_obj = |doc: &mut Document, part_id: u32, obj: InlineObject| {
        if let Some(part) = doc.parts.get_mut(&part_id)
            && let Some(Block::Para(p)) = part.blocks.first_mut().map(Arc::make_mut)
        {
            let at = p.len();
            let _ = p.insert_object(at, obj, &CharProps::default());
        }
    };

    // Original: body + paired footnote 1 with red image under key "image1.png".
    let mut orig = Session::new(Document::from_text("Para one.\nPara two."));
    orig.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    orig.run("references.footnote", &json!({"text": "Shared note "})).unwrap();
    let orig_fn1_id = orig.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    orig.doc.media.insert("image1.png".into(), Arc::new(red_png.clone()));
    append_obj(&mut orig.doc, orig_fn1_id, image_obj("image1.png"));

    // Revised: paired footnote 1 has blue image under the SAME key "image1.png";
    // inserted footnote 2 has a direct image ("image1.png" = blue) and a nested text box
    // ("image2.png" = green, absent from original).
    let mut rev = Session::new(Document::from_text("Para one.\nPara two."));
    rev.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Shared note "})).unwrap();
    rev.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    rev.run("references.footnote", &json!({"text": "Adopted note "})).unwrap();

    let rev_fn_ids: Vec<u32> = rev.doc.parts.iter().filter(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).collect();
    assert_eq!(rev_fn_ids.len(), 2);
    let rev_fn1_id = rev_fn_ids[0];
    let rev_fn2_id = rev_fn_ids[1];

    rev.doc.media.insert("image1.png".into(), Arc::new(blue_png.clone()));
    rev.doc.media.insert("image2.png".into(), Arc::new(green_png.clone()));
    append_obj(&mut rev.doc, rev_fn1_id, image_obj("image1.png"));

    let nested_tb_id = rev.doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Nested ", CharProps::default()))]);
    append_obj(&mut rev.doc, nested_tb_id, image_obj("image2.png"));
    let outer_tb_id = rev.doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Outer ", CharProps::default()))]);
    append_obj(&mut rev.doc, outer_tb_id, tb_obj(nested_tb_id));
    append_obj(&mut rev.doc, rev_fn2_id, image_obj("image1.png"));
    append_obj(&mut rev.doc, rev_fn2_id, tb_obj(outer_tb_id));

    let pid = std::process::id();
    let rev_path = std::env::temp_dir().join(format!("wc-rev-note-media-{pid}.docx"));
    let out_path = std::env::temp_dir().join(format!("wc-out-note-media-{pid}.docx"));
    crate::io::save_path(&rev_path, &rev.doc).unwrap();
    let reopened_rev = crate::io::open_path(&rev_path).unwrap();
    assert!(reopened_rev.media.contains_key("image1.png"), "reopened revised DOCX uses colliding source key image1.png");

    let mut s = orig;
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    assert!(r["changes"].as_u64().unwrap() >= 1);

    // Save comparison result to DOCX and reopen to verify media keys and bytes survive roundtrip.
    crate::io::save_path(&out_path, &s.doc).unwrap();
    let loaded = crate::io::open_path(&out_path).unwrap();
    let _ = std::fs::remove_file(&out_path);

    let mut loaded_fns: Vec<&wordcraft_doc::Part> = loaded.parts.values().filter(|p| p.kind == wordcraft_doc::PartKind::Footnote).collect();
    assert_eq!(loaded_fns.len(), 2);
    loaded_fns.sort_by_key(|p| p.blocks[0].as_para().map(Paragraph::plain_text).unwrap_or_default());
    let (adopted_fn, paired_fn) = if loaded_fns[0].blocks[0].as_para().unwrap().plain_text().contains("Adopted note") {
        (loaded_fns[0], loaded_fns[1])
    } else {
        (loaded_fns[1], loaded_fns[0])
    };

    // Paired note keeps original red image (deleted) and remapped blue image (inserted).
    let paired_imgs: Vec<&str> = paired_fn.blocks[0]
        .as_para()
        .unwrap()
        .objects
        .iter()
        .filter_map(|o| if let InlineObject::Image { media, .. } = o { Some(media.as_str()) } else { None })
        .collect();
    assert_eq!(paired_imgs.len(), 2, "paired note retains original and revised images: {paired_imgs:?}");
    let paired_bytes: Vec<&[u8]> = paired_imgs.iter().map(|k| loaded.media.get(*k).expect("paired image bytes present").as_slice()).collect();
    assert!(paired_bytes.contains(&red_png.as_slice()), "paired note kept original red image");
    assert!(paired_bytes.contains(&blue_png.as_slice()), "paired note kept revised blue image");

    // Adopted note keeps its blue image and its nested text box's green image.
    let adopted_para = adopted_fn.blocks[0].as_para().unwrap();
    let adopted_img_key =
        adopted_para.objects.iter().find_map(|o| if let InlineObject::Image { media, .. } = o { Some(media.as_str()) } else { None }).unwrap();
    assert_eq!(loaded.media.get(adopted_img_key).expect("adopted note image").as_slice(), blue_png.as_slice());

    let loaded_outer_tb_id = adopted_para.objects.iter().find_map(InlineObject::text_box).expect("adopted outer text box");
    let loaded_nested_tb_id = loaded.parts[&loaded_outer_tb_id].blocks[0]
        .as_para()
        .unwrap()
        .objects
        .iter()
        .find_map(InlineObject::text_box)
        .expect("adopted nested text box");
    let nested_img_key = loaded.parts[&loaded_nested_tb_id].blocks[0]
        .as_para()
        .unwrap()
        .objects
        .iter()
        .find_map(|o| if let InlineObject::Image { media, .. } = o { Some(media.as_str()) } else { None })
        .unwrap();
    assert_eq!(loaded.media.get(nested_img_key).expect("nested text box image").as_slice(), green_png.as_slice());
}

/// #3518: every run and paragraph mark of a story, as (story, path, lang, noProof) rows.
fn proofing_rows(s: &Session) -> Vec<(StoryRef, Option<String>, Option<bool>)> {
    let stories = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k)));
    let mut out = Vec::new();
    for st in stories {
        for path in s.doc.para_paths(st) {
            let Some(p) = s.doc.para(st, &path) else { continue };
            out.push((st, p.mark.lang.clone(), p.mark.no_proof));
            out.extend(p.runs.iter().map(|r| (st, r.props.lang.clone(), r.props.no_proof)));
        }
    }
    out
}

/// A document with its text in German in the body, a table cell, a header, a footnote, a comment
/// and a text box, as a Word DOCX keeps a `w:lang` on each run, plus a glossary entry.
fn multi_story_doc() -> Session {
    use wordcraft_doc::{Block, BuildingBlock, CharProps, Paragraph, PartKind, Table};
    let de = || CharProps { lang: Some("de-DE".into()), ..Default::default() };
    let blk = |t: &str| Arc::new(Block::Para(Paragraph::with_text(t, de())));
    let mut d = Document::from_text("Guten Tag");
    d.body = vec![blk("Guten Tag")];
    let mut t = Table::new(1, 2, 200.0);
    if let Some(c) = t.rows.first_mut().and_then(|r| r.cells.first_mut()) {
        c.blocks = vec![blk("Zelle")];
    }
    d.body.push(Arc::new(Block::Table(t)));
    d.body.push(blk("Ende"));
    for kind in [PartKind::Header, PartKind::Footnote, PartKind::Comment, PartKind::TextBox] {
        d.add_part(kind, vec![blk("Teil")]);
    }
    d.glossary.push(BuildingBlock { name: "g".into(), blocks: vec![blk("Baustein")], ..Default::default() });
    Session::new(d)
}

#[test]
fn language_scope_document_sets_every_story() {
    let mut s = multi_story_doc();
    s.run("select.text", &json!({"text": "Guten"})).unwrap();
    let (sel, before) = (s.sel.clone(), s.doc.clone());
    let rows = proofing_rows(&s);
    assert!(rows.len() >= 10 && rows.iter().any(|r| r.1.as_deref() == Some("de-DE")));
    s.run("review.language", &json!({"lang": "fr-FR", "scope": "document"})).unwrap();
    // Runs that had their own language, the paragraph marks and the empty cell: all French.
    let rows = proofing_rows(&s);
    assert!(rows.iter().all(|r| r.1.as_deref() == Some("fr-FR")), "{rows:?}");
    for kind_story in s.doc.parts.keys() {
        assert!(rows.iter().any(|r| r.0 == StoryRef::Part(*kind_story)));
    }
    assert!(s.doc.plain_text(StoryRef::Body).contains("Zelle"));
    let g = &s.doc.glossary[0].blocks;
    assert_eq!(g[0].as_para().map(|p| p.runs[0].props.lang.clone()), Some(Some("fr-FR".into())));
    assert_eq!(g[0].as_para().map(|p| p.mark.lang.clone()), Some(Some("fr-FR".into())));
    // The selection stays; the document is modified.
    assert_eq!(s.sel, sel);
    assert!(s.doc != before);
    // One undo restores everything.
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.doc == before);
    assert_eq!(s.sel, sel);
}

#[test]
fn language_scope_document_no_proof_and_pending() {
    let mut s = multi_story_doc();
    s.run("review.language", &json!({"noProof": true, "scope": "document"})).unwrap();
    assert!(proofing_rows(&s).iter().all(|r| r.2 == Some(true)));
    // The language itself wasn't asked for and stays.
    assert!(proofing_rows(&s).iter().any(|r| r.1.as_deref() == Some("de-DE")));
    // Formatting waiting for typing follows.
    s.run("format.bold", &json!({})).unwrap();
    s.run("review.language", &json!({"lang": "pl-PL", "scope": "document"})).unwrap();
    assert_eq!(s.pending.as_ref().and_then(|p| p.lang.as_deref()), Some("pl-PL"));
}

/// Document scope returns the caret/selection like the selection path, plus the scope.
#[test]
fn language_scope_document_returns_the_selection_result() {
    let mut s = multi_story_doc();
    s.run("select.text", &json!({"text": "Guten"})).unwrap();
    let out = s.run("review.language", &json!({"lang": "fr-FR", "scope": "document"})).unwrap();
    assert_eq!(out["scope"], "document");
    assert_eq!(out["anchor"], crate::cmd::pos_json(&s.sel.anchor), "{out}");
    assert_eq!(out["focus"], crate::cmd::pos_json(&s.sel.focus), "{out}");
}

/// Tracked formatting records only the body and parts, so while it is on the glossary (outside
/// any story) is left alone instead of changing untracked; with tracking off it changes.
#[test]
fn language_scope_document_skips_glossary_while_tracking_formatting() {
    let gloss = |s: &Session| s.doc.glossary[0].blocks[0].as_para().map(|p| (p.runs[0].props.lang.clone(), p.mark.lang.clone()));
    let mut s = multi_story_doc();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("review.trackingOptions", &json!({"trackFormatting": true})).unwrap();
    let out = s.run("review.language", &json!({"lang": "fr-FR", "scope": "document"})).unwrap();
    assert_eq!(out["glossarySkipped"], true, "{out}");
    assert_eq!(gloss(&s), Some((Some("de-DE".into()), Some("de-DE".into()))));
    assert!(proofing_rows(&s).iter().all(|r| r.1.as_deref() == Some("fr-FR")));
    assert!(s.doc.revisions.iter().any(|r| r.kind == wordcraft_doc::RevisionKind::Format), "the body change is tracked");
    let mut s = multi_story_doc();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("review.trackingOptions", &json!({"trackFormatting": false})).unwrap();
    let out = s.run("review.language", &json!({"lang": "fr-FR", "scope": "document"})).unwrap();
    assert!(out.get("glossarySkipped").is_none(), "{out}");
    assert_eq!(gloss(&s), Some((Some("fr-FR".into()), Some("fr-FR".into()))));
}

#[test]
fn language_default_scope_is_selection_only() {
    let mut s = multi_story_doc();
    s.run("select.text", &json!({"text": "Guten"})).unwrap();
    s.run("review.language", &json!({"lang": "fr-FR"})).unwrap();
    let rows = proofing_rows(&s);
    assert!(rows.iter().any(|r| r.1.as_deref() == Some("fr-FR")));
    assert!(rows.iter().filter(|r| r.1.as_deref() == Some("fr-FR")).count() < rows.len() / 2);
    let mut s = multi_story_doc();
    s.run("select.text", &json!({"text": "Guten"})).unwrap();
    s.run("review.language", &json!({"lang": "fr-FR", "scope": "selection"})).unwrap();
    assert_eq!(proofing_rows(&s), rows);
}

#[test]
fn language_bad_scope_is_a_params_error() {
    let mut s = multi_story_doc();
    let before = s.doc.clone();
    for bad in [json!("everything"), json!(1), json!(true), json!(["document"])] {
        let e = s.run("review.language", &json!({"lang": "fr-FR", "detect": false, "scope": bad})).unwrap_err();
        assert!(matches!(e, CmdError::Params(_)), "{e:?}");
    }
    assert!(s.doc == before);
    assert!(s.prefs.detect_language);
}

/// Document scope is refused under editing protection, before anything changes.
#[test]
fn language_document_scope_is_refused_under_protection() {
    for mode in ["readOnly", "comments", "forms"] {
        let mut s = multi_story_doc();
        s.doc.settings.protection = Some(mode.into());
        let before = s.doc.clone();
        let e = s.run("review.language", &json!({"lang": "fr-FR", "detect": false, "scope": "document"})).unwrap_err();
        assert!(matches!(e, CmdError::Disabled(_)), "{mode}: {e:?}");
        assert!(s.doc == before, "{mode}: nothing changed");
        assert!(s.prefs.detect_language, "{mode}: the detect preference is untouched");
    }
}

// ============================================================================================
// Compare Documents: formatting property changes (`w:tcPrChange`, `w:trPrChange`,
// `w:tblPrChange`, `w:sectPrChange`, `w:pPrChange`).
// ============================================================================================

/// Save `revised` and Compare Documents against `original` (in memory), returning the result
/// session and the command's JSON. `tag` names the temp file (tests run in parallel).
fn compare_saved(tag: &str, original: Document, revised: &Document, opts: Value) -> (Session, Value) {
    let path = std::env::temp_dir().join(format!("wc-compare-fmt-{}-{tag}.docx", std::process::id()));
    crate::io::save_path(&path, revised).unwrap();
    let mut args = opts;
    if let Value::Object(o) = &mut args {
        o.insert("path".into(), json!(path.to_string_lossy()));
    }
    let mut s = Session::new(original);
    let r = s.run("review.compare", &args).unwrap();
    let _ = std::fs::remove_file(&path);
    (s, r)
}

/// A document whose body is one 2×2 table of "A" cells, after `f` adjusts its properties.
fn table_doc(f: impl FnOnce(&mut wordcraft_doc::table::Table)) -> Document {
    use wordcraft_doc::table::{Cell, Row, Table};
    let row = || Row { cells: vec![Cell::with_text("A"), Cell::with_text("A")], ..Default::default() };
    let mut t = Table { grid: vec![100.0, 100.0], rows: vec![row(), row()], ..Default::default() };
    f(&mut t);
    let mut d = Document::from_text("x");
    // A trailing paragraph, as Word keeps after a table at the end of a document: the round trip
    // through .docx in these tests preserves it, so it never shows up as a spurious change.
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    d
}

/// A matched table whose grid differs still has its property changes recorded: a cell's shading
/// change is a `w:tcPrChange` that Reject undoes, and the revised grid stays as it is.
#[test]
fn compare_records_property_changes_of_a_matched_table_whose_grid_differs() {
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::table::{Cell, Row, Table};
    let doc = |grid: f32, shading: Option<Rgb>| {
        let mut cell = Cell::with_text("A");
        cell.props.shading = shading;
        let t = Table { grid: vec![grid], rows: vec![Row { cells: vec![cell], ..Default::default() }], ..Default::default() };
        let mut d = Document::from_text("x");
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d
    };
    let (mut s, r) = compare_saved("grid_differs", doc(100.0, Some(Rgb(0, 0xFF, 0))), &doc(120.0, Some(Rgb(0xFF, 0, 0))), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body[0].as_table().unwrap();
    assert!(t.rows[0].cells[0].props.fmt_change.is_some(), "the cell's shading change is tracked");
    let revised_grid = t.grid.clone();
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body[0].as_table().unwrap();
    assert_eq!(t.rows[0].cells[0].props.shading, Some(Rgb(0, 0xFF, 0)), "Reject restores the original shading");
    assert_eq!(t.grid, revised_grid, "the revised grid stays");
}

/// Where the grid differs, cells pair by effective span: a native cell that omits `span` (0) lines
/// up with one that says 1, so its shading change is still recorded. The percentage width follows
/// the grid like the absolute one: Reject restores the shading and leaves the revised widths.
#[test]
fn compare_regridded_cells_pair_by_effective_span_and_keep_the_revised_widths() {
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::table::{Cell, Row, Table};
    let doc = |grid: f32, span: u32, pct: f32, shading: Option<Rgb>| {
        let mut cell = Cell::with_text("A");
        cell.props.span = span;
        cell.props.width_pct = Some(pct);
        cell.props.shading = shading;
        let t = Table { grid: vec![grid], rows: vec![Row { cells: vec![cell], ..Default::default() }], ..Default::default() };
        let mut d = Document::from_text("x");
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d
    };
    let (mut s, r) = compare_saved_json("regrid_span_pct", doc(100.0, 1, 50.0, None), &doc(120.0, 0, 75.0, Some(Rgb(0xFF, 0, 0))), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let cell = &s.doc.body[0].as_table().unwrap().rows[0].cells[0];
    assert!(cell.props.fmt_change.is_some(), "the shading change is tracked");
    let widths = (cell.props.width, cell.props.width_pct);
    s.run("review.rejectAll", &json!({})).unwrap();
    let cell = &s.doc.body[0].as_table().unwrap().rows[0].cells[0];
    assert_eq!(cell.props.shading, None, "Reject restores the original shading");
    assert_eq!((cell.props.width, cell.props.width_pct), widths, "the revised widths stay with the revised grid");
}

/// A shading-only change on a cell that spans columns lists the shading, not the span (a merge is
/// structure; a Compare record stores it stripped).
#[test]
fn compare_does_not_list_a_cells_unchanged_span_as_a_property_change() {
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::table::{Cell, Row, Table};
    let doc = |shading: Option<Rgb>| {
        let mut cell = Cell::with_text("A");
        cell.props.span = 2;
        cell.props.shading = shading;
        let t = Table { grid: vec![100.0, 100.0], rows: vec![Row { cells: vec![cell], ..Default::default() }], ..Default::default() };
        let mut d = Document::from_text("x");
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d
    };
    let (mut s, r) = compare_saved("span_unchanged", doc(None), &doc(Some(Rgb(0xFF, 0, 0))), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let list = s.run("review.changes", &json!({})).unwrap();
    let props: Vec<&str> =
        list.as_array().unwrap().iter().flat_map(|c| c["props"].as_array().into_iter().flatten()).filter_map(|p| p["prop"].as_str()).collect();
    assert!(props.contains(&"shading"), "{list}");
    assert!(!props.contains(&"span"), "{list}");
}

/// A cell's shading/width/borders-only change: the table survives as one table, the cell gets a
/// `w:tcPrChange` (so Reject restores the original properties and Accept keeps the revised ones).
#[test]
fn compare_records_cell_property_changes() {
    use wordcraft_doc::props::{Rgb, VAlign};
    let original = || table_doc(|_| {});
    let revised = || {
        table_doc(|t| {
            t.rows[0].cells[0].props.shading = Some(Rgb(0xFF, 0, 0));
            t.rows[0].cells[0].props.width = Some(150.0);
            t.rows[1].cells[1].props.valign = Some(VAlign::Center);
        })
    };
    let (mut s, r) = compare_saved("cell", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    assert_eq!(s.doc.body.iter().filter(|b| b.as_table().is_some()).count(), 1, "the matched table stays one table");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.rows[0].cells[0].props.fmt_change.is_some(), "the shaded/widened cell has a w:tcPrChange");
    assert!(t.rows[1].cells[1].props.fmt_change.is_some(), "the re-aligned cell has a w:tcPrChange");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].cells[0].props.shading, None, "reject restores the original shading");
    assert_eq!(t.rows[0].cells[0].props.width, None, "reject restores the original width");
    assert_eq!(t.rows[1].cells[1].props.valign, None, "reject restores the original alignment");

    let (mut s, _) = compare_saved("cell", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].cells[0].props.shading, Some(Rgb(0xFF, 0, 0)), "accept keeps the revised shading");
    assert_eq!(t.rows[1].cells[1].props.valign, Some(VAlign::Center));
    assert!(t.rows[0].cells[0].props.fmt_change.is_none(), "accept drops the change record");
}

/// A row height/alignment-only change: `w:trPrChange` on the row.
#[test]
fn compare_records_row_property_changes() {
    use wordcraft_doc::props::HeightRule;
    let original = || table_doc(|_| {});
    let revised = || {
        table_doc(|t| {
            t.rows[1].props.height = Some(30.0);
            t.rows[1].props.height_rule = HeightRule::AtLeast;
            t.rows[0].props.cant_split = true;
        })
    };
    let (mut s, r) = compare_saved("row", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.rows[1].props.fmt_change.is_some(), "a row height change yields w:trPrChange");
    assert!(t.rows[0].props.fmt_change.is_some(), "cantSplit yields w:trPrChange");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[1].props.height, None, "reject restores the original row height");
    assert!(!t.rows[0].props.cant_split, "reject restores the original cantSplit");

    let (mut s, _) = compare_saved("row", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[1].props.height, Some(30.0), "accept keeps the revised row height");
    assert!(t.rows[0].props.cant_split);
    assert!(t.rows[1].props.fmt_change.is_none());
}

#[test]
fn compare_row_formatting_reject_preserves_grid_gaps_after_docx_round_trip() {
    use wordcraft_doc::props::{CellPicture, RowProps};

    let build = |picture: &[u8], cant_split| {
        let mut doc = table_doc(|t| {
            t.grid = vec![100.0; 4];
            t.rows[0].props = RowProps { grid_before: 1, w_before: Some(72.0), grid_after: 1, w_after: Some(60.0), cant_split, ..Default::default() };
        });
        let media = doc.add_media(picture.to_vec(), "png");
        let Block::Table(table) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected a table") };
        table.rows[0].cells[0].props.picture = Some(Box::new(CellPicture { media, size: [10.0, 10.0], ..Default::default() }));
        doc
    };
    let original = build(b"original", false);
    let row_props = |doc: &Document| doc.body[0].as_table().unwrap().rows[0].props.clone();
    for (name, picture) in [("same_media", b"original".as_slice()), ("changed_media", b"revised".as_slice())] {
        let (compared, _) = compare_saved_json(name, original.clone(), &build(picture, true), json!({}));
        let live = row_props(&compared.doc);
        assert!(live.cant_split && live.fmt_change.is_some(), "{name}");
        let reopened = wordcraft_docx::read(&wordcraft_docx::write(&compared.doc).unwrap()).unwrap();
        for doc in [compared.doc, reopened] {
            let mut reject = Session::new(doc);
            reject.run("review.rejectAll", &json!({})).unwrap();
            assert_eq!(row_props(&reject.doc), row_props(&original), "{name}: Reject must retain both grid gaps");
        }
    }
}

/// A table style/alignment-only change: `w:tblPrChange` on the table.
#[test]
fn compare_records_table_property_changes() {
    use wordcraft_doc::props::Align;
    let original = || table_doc(|_| {});
    let revised = || {
        table_doc(|t| {
            t.props.style = Some("TableGrid".into());
            t.props.align = Some(Align::Center);
        })
    };
    let (mut s, r) = compare_saved("tbl", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.props.fmt_change.is_some(), "a table style/alignment change yields w:tblPrChange");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.props.style, None, "reject restores the original table style");
    assert_eq!(t.props.align, None, "reject restores the original table alignment");

    let (mut s, _) = compare_saved("tbl", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.props.style.as_deref(), Some("TableGrid"), "accept keeps the revised table style");
    assert_eq!(t.props.align, Some(Align::Center));
    assert!(t.props.fmt_change.is_none());
}

/// A matched table whose `tblLayout` and top cell margin change (fixed → autofit; top margin
/// 0 → 100 dxa): the live `w:tblPr` carries the revised values and the emitted `w:tblPrChange`
/// holds the base ones, so Accept keeps revised and Reject restores base.
#[test]
fn compare_table_layout_and_margins_keep_live_revised_and_record_base() {
    let original = || {
        table_doc(|t| {
            t.props.fixed = true;
            t.props.cell_margins = Some([0.0, 108.0, 0.0, 108.0]);
        })
    };
    let revised = || {
        table_doc(|t| {
            t.props.fixed = false;
            t.props.cell_margins = Some([5.0, 108.0, 0.0, 108.0]);
        })
    };
    let (s, r) = compare_saved("tbllayout", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(!t.props.fixed, "live tblPr is autofit (revised)");
    assert_eq!(t.props.cell_margins.map(|m| m[0]), Some(5.0), "live tblPr carries the revised top margin");
    let ch = t.props.fmt_change.as_ref().expect("a table property change yields w:tblPrChange");
    assert!(ch.old.fixed, "the record holds the base fixed layout");
    assert_eq!(ch.old.cell_margins.map(|m| m[0]), Some(0.0), "the record holds the base top margin");

    let (mut s, _) = compare_saved("tbllayout", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(!t.props.fixed, "accept keeps the revised autofit layout");
    assert_eq!(t.props.cell_margins.map(|m| m[0]), Some(5.0), "accept keeps the revised top margin");
    assert!(t.props.fmt_change.is_none());

    let (mut s, _) = compare_saved("tbllayout", original(), &revised(), json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.props.fixed, "reject restores the base fixed layout");
    assert_eq!(t.props.cell_margins.map(|m| m[0]), Some(0.0), "reject restores the base top margin");
}

/// A final-section margin/page-size-only difference: exactly one change, the revised section's
/// properties win with `w:sectPrChange`, and Reject restores the original's.
#[test]
fn compare_records_the_final_sections_properties() {
    let original = || Document::from_text("Same text.");
    let revised = || {
        let mut d = Document::from_text("Same text.");
        d.last_section.margin_left = 144.0;
        d.last_section.page_w = 595.0;
        d
    };
    let (mut s, r) = compare_saved("sect", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "a section-only difference is one change: {r}");
    assert!(s.doc.last_section.fmt_change.is_some(), "the final section carries w:sectPrChange");
    assert_eq!(s.doc.last_section.margin_left, 144.0, "the revised section properties win");
    assert_eq!(s.doc.last_section.page_w, 595.0);
    s.run("review.rejectAll", &json!({})).unwrap();
    assert!(s.doc.last_section.fmt_change.is_none(), "reject drops the change record");
    assert_eq!(s.doc.last_section.margin_left, 72.0, "reject restores the original margin");
    assert_eq!(s.doc.last_section.page_w, 612.0, "reject restores the original page width");

    let (mut s, _) = compare_saved("sect", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.last_section.margin_left, 144.0, "accept keeps the revised margin");
    assert_eq!(s.doc.last_section.page_w, 595.0);
    assert!(s.doc.last_section.fmt_change.is_none());
}

/// Plain-text input carries no section of its own: the section `Document::from_text` builds is
/// a synthetic default, not an authored page layout. Comparing text against a document whose
/// final section has nondefault margins/page size must therefore keep the document's section —
/// no `w:sectPrChange`, no layout reset — whether the text is identical or edited.
#[test]
fn compare_plain_text_input_keeps_the_documents_final_section() {
    let original = || {
        let mut d = Document::from_text("Same text.");
        d.last_section.margin_left = 144.0;
        d.last_section.page_w = 595.0;
        d
    };
    // Identical text: no change at all, and the section is untouched.
    let mut s = Session::new(original());
    let r = s.run("review.compare", &json!({"text": "Same text."})).unwrap();
    assert_eq!(r["changes"], 0, "identical plain text is no change: {r}");
    assert!(s.doc.last_section.fmt_change.is_none(), "plain-text input records no w:sectPrChange");
    assert_eq!(s.doc.last_section.margin_left, 144.0, "the original margin survives");
    assert_eq!(s.doc.last_section.page_w, 595.0, "the original page width survives");
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.last_section.margin_left, 144.0, "accept cannot commit a layout reset that was never a change");
    assert_eq!(s.doc.last_section.page_w, 595.0);

    // Edited text: the text edit is the only change; the section still survives.
    let mut s = Session::new(original());
    let r = s.run("review.compare", &json!({"text": "Edited text."})).unwrap();
    assert_eq!(r["changes"], 1, "only the text edit is a change: {r}");
    assert!(s.doc.last_section.fmt_change.is_none(), "an edited plain text records no w:sectPrChange either");
    assert_eq!(s.doc.last_section.margin_left, 144.0, "the original margin survives the edit");
    assert_eq!(s.doc.last_section.page_w, 595.0, "the original page width survives the edit");
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Edited text.");
    assert_eq!(s.doc.last_section.margin_left, 144.0, "accept keeps the original layout");
    assert_eq!(s.doc.last_section.page_w, 595.0);
}

#[test]
fn compare_uses_the_imported_files_page_layout_only_when_the_format_provides_it() {
    let mut original = Document::from_text("Same text.");
    original.last_section.margin_left = 144.0;
    let mut revised = original.clone();
    revised.last_section.margin_left = 100.0;

    let docx = crate::io::save_bytes("revised.docx", &revised).unwrap();
    let mut utf32 = vec![0xff, 0xfe, 0, 0];
    utf32.extend("Same text.".chars().flat_map(|c| (c as u32).to_le_bytes()));
    let cases: [(&str, &[u8], bool); 8] = [
        ("utf32", &utf32, false),
        ("utf32.log", &utf32, false),
        ("utf32.txt", &utf32, false),
        ("markdown.md", b"**Same text.**", false),
        ("page.html", b"<!DOCTYPE html><html><body><p>Same text.</p></body></html>", false),
        ("web.doc", b"<!DOCTYPE html><html><body><p>Same text.</p></body></html>", false),
        ("document", &docx, true),
        ("document.log", &docx, true),
    ];
    for (name, bytes, authored_layout) in cases {
        let path = std::env::temp_dir().join(format!("wc-compare-page-layout-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let mut s = Session::new(original.clone());
        let result = s.run("review.compare", &json!({"path": path.to_string_lossy()}));
        std::fs::remove_file(path).unwrap();
        result.unwrap();

        assert_eq!(s.doc.last_section.fmt_change.is_some(), authored_layout, "{name}");
        let expected = if authored_layout { revised.last_section.margin_left } else { original.last_section.margin_left };
        assert_eq!(s.doc.last_section.margin_left, expected, "{name}");
        if name == "markdown.md" {
            assert_eq!(s.doc.body[0].as_para().unwrap().runs[0].props.bold, Some(true), "Markdown still contributes run formatting");
        }
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(s.doc.last_section, original.last_section, "{name}");
    }
}

#[test]
fn compare_latex_imports_keep_the_original_final_section() {
    let latex = br"\documentclass{article}\begin{document}Same text.\end{document}";
    for ext in ["tex", "latex", "ltx"] {
        let path = std::env::temp_dir().join(format!("wc-compare-page-layout-{}-same.{ext}", std::process::id()));
        std::fs::write(&path, latex).unwrap();
        let mut original = crate::io::open_path(&path).unwrap();
        original.last_section.margin_left = 144.0;
        let section = original.last_section.clone();
        let mut s = Session::new(original);
        let result = s.run("review.compare", &json!({"path": path.to_string_lossy()}));
        std::fs::remove_file(path).unwrap();
        let r = result.unwrap();

        assert_eq!(r["changes"], 0, "same.{ext}: {r}");
        assert!(s.doc.last_section.fmt_change.is_none(), "same.{ext}");
        assert_eq!(s.doc.last_section, section, "same.{ext}");
        s.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(s.doc.last_section, section, "same.{ext}");
    }
}

/// A paragraph-embedded section change (`w:sectPr` in `w:pPr`) is tracked as `w:sectPrChange`.
#[test]
fn compare_records_a_paragraph_sections_properties() {
    let doc = |margin: f32| {
        let mut d = Document::from_text("A\nB");
        let p = d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let sec = wordcraft_doc::SectionProps { margin_left: margin, ..Default::default() };
        p.section = Some(Box::new(sec));
        p.touch();
        d
    };
    let (mut s, r) = compare_saved("parasect", doc(72.0), &doc(144.0), json!({}));
    assert_eq!(r["changes"], 1, "a paragraph-section-only difference is one change: {r}");
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(p.section.as_deref().is_some_and(|x| x.fmt_change.is_some()), "the paragraph's section carries w:sectPrChange");
    s.run("review.rejectAll", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert_eq!(p.section.as_deref().map(|x| x.margin_left), Some(72.0), "reject restores the original section");

    let (mut s, _) = compare_saved("parasect", doc(72.0), &doc(144.0), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert_eq!(p.section.as_deref().map(|x| x.margin_left), Some(144.0), "accept keeps the revised section");
}

/// A table whose text changed doesn't match as one table, so it still goes through the existing
/// delete/insert path: no property compare, Accept keeps the revised text, Reject the original.
#[test]
fn compare_a_table_whose_text_changed_is_not_property_compared() {
    let original = table_doc(|_| {});
    let revised = table_doc(|t| {
        t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("B", CharProps::default()))];
    });
    let (mut s, r) = compare_saved("tabletext", original, &revised, json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    assert!(
        !s.doc
            .body
            .iter()
            .filter_map(|b| b.as_table())
            .flat_map(|t| t.rows.iter())
            .flat_map(|r| r.cells.iter())
            .any(|c| c.props.fmt_change.is_some()),
        "a changed-text table must not be property-compared"
    );
    // It is a delete/insert pair (the original marked deleted, the revised marked inserted), so
    // Accept keeps the revised text and Reject the original.
    let tables: Vec<&wordcraft_doc::table::Table> = s.doc.body.iter().filter_map(|b| b.as_table()).collect();
    assert_eq!(tables.len(), 2, "the changed-text table is a delete/insert pair, not one matched table");
    let marked =
        |t: &wordcraft_doc::table::Table, f: fn(&CharProps) -> bool| t.rows[0].cells[0].blocks[0].as_para().unwrap().runs.iter().any(|r| f(&r.props));
    assert!(marked(tables[0], |c| c.del.is_some()), "the original table is marked deleted");
    assert!(marked(tables[1], |c| c.ins.is_some()), "the revised table is marked inserted");
    s.run("review.acceptAll", &json!({})).unwrap();
    assert!(cell_texts(&s).contains(&"B".to_string()), "accept keeps the revised table text");

    let (mut s, _) = compare_saved("tabletext", table_doc(|_| {}), &revised, json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    assert!(cell_texts(&s).contains(&"A".to_string()), "reject keeps the original table text");
    assert!(!cell_texts(&s).contains(&"B".to_string()), "reject drops the revised table text");
}

/// Every cell paragraph's text across all tables in the body.
fn cell_texts(s: &Session) -> Vec<String> {
    s.doc
        .body
        .iter()
        .filter_map(|b| b.as_table())
        .flat_map(|t| t.rows.iter())
        .flat_map(|r| r.cells.iter())
        .flat_map(|c| c.blocks.iter())
        .filter_map(|b| b.as_para())
        .map(|p| p.plain_text())
        .collect()
}

/// A numbering-only difference is a paragraph-format change: recorded as a `w:pPrChange` (whose
/// stored snapshot keeps the original numbering, so rejecting restores it), exactly as on main,
/// until a `w:numberingChange` emitter exists.
#[test]
fn compare_a_numbering_only_difference_is_a_paragraph_formatting_change() {
    use wordcraft_doc::props::NumRef;
    // Unit: the paragraph-format comparison keeps numbering, so the difference records a change
    // whose stored original carries the original (un-numbered) properties.
    let old = Paragraph::with_text("A", CharProps::default());
    let mut new = Paragraph::with_text("A", CharProps::default());
    new.props.numbering = Some(NumRef { num: 1, level: 0 });
    let mut revs = Vec::new();
    crate::cmd::fmt_revisions::compare_formatting(&old, &mut new, &mut revs, "Reviewer", "2026-01-01T00:00:00Z");
    let ch = new.props.fmt_change.as_ref().expect("a numbering-only difference yields a w:pPrChange");
    assert!(ch.old.numbering.is_none(), "the stored original keeps the original (un-numbered) properties");
    assert_eq!(revs.iter().filter(|r| r.kind == RevisionKind::Format).count(), 1, "the change records one formatting revision");

    // End to end: a list applied to otherwise identical text is a formatting change.
    let mut rev = Session::new(Document::from_text("A"));
    let r = rev.run("list.define", &json!({"levels": [{"format": "decimal", "text": "%1."}], "apply": false})).unwrap();
    let num = r["num"].as_u64().unwrap() as u32;
    rev.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });
    let (mut s, r) = compare_saved("num", Document::from_text("A"), &rev.doc, json!({}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(p.props.numbering.is_some(), "the revised list survives the comparison");
    assert!(p.props.fmt_change.is_some(), "a list-only difference is recorded as w:pPrChange");
    assert_eq!(r["changes"], 1, "numbering is a formatting change: {r}");
    s.run("review.rejectAll", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(p.props.numbering.is_none(), "reject restores the original (un-numbered) paragraph");
    assert!(p.props.fmt_change.is_none(), "reject drops the change record");

    // End to end, the other way: a list removed records a change and rejecting restores the list.
    let numbered = |text: &str| {
        let mut s = Session::new(Document::from_text(text));
        let r = s.run("list.define", &json!({"levels": [{"format": "decimal", "text": "%1."}], "apply": false})).unwrap();
        let num = r["num"].as_u64().unwrap() as u32;
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });
        s.doc
    };
    let original = numbered("A");
    let original_num =
        original.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering.expect("the original paragraph is numbered");
    let (mut s, r) = compare_saved("numremoved", original, &Document::from_text("A"), json!({}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(p.props.numbering.is_none(), "the revised (un-numbered) paragraph survives");
    assert!(p.props.fmt_change.is_some(), "removing a list is recorded as w:pPrChange");
    let ch = p.props.fmt_change.as_ref().expect("removing a list yields a w:pPrChange");
    assert_eq!(ch.old.numbering, Some(original_num), "the stored original carries exactly the original numbering");
    assert_eq!(r["changes"], 1, "removing a list is a formatting change: {r}");
    s.run("review.rejectAll", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(p.props.numbering.is_some(), "reject restores the original numbering");
    assert_eq!(p.props.numbering, Some(original_num), "reject restores exactly the original numbering");
    assert!(p.props.fmt_change.is_none(), "reject drops the change record");
}

/// A document whose body is `text` and whose final section carries a header with `header`: a
/// reference, which is content rather than a section property.
fn doc_with_header(header: &str) -> Document {
    let mut d = Document::from_text("Same text.");
    let id = d.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text(header, CharProps::default()))]);
    d.last_section.headers.default = Some(id);
    d
}

/// A header/footer-only difference in the final section is content, not a property: it records no
/// `w:sectPrChange`, and the result keeps the ORIGINAL references (never the revised document's).
#[test]
fn compare_a_reference_only_final_section_change_records_nothing() {
    let original = doc_with_header("Original header.");
    let original_id = original.last_section.headers.default.unwrap();
    let revised = doc_with_header("Revised header.");
    let (s, r) = compare_saved("sectref", original, &revised, json!({}));
    assert_eq!(r["changes"], 0, "a header-only final-section difference is no change: {r}");
    assert!(s.doc.last_section.fmt_change.is_none(), "a reference-only change records no w:sectPrChange");
    assert_eq!(s.doc.last_section.headers.default, Some(original_id), "the result keeps the original header reference");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.", "the result shows the original header, not the revised one");
}

/// A reference plus a margin change: exactly one `w:sectPrChange`, the revised margins win, but the
/// adopted section keeps the ORIGINAL references — so the revised document's stories never leak in
/// untracked, and Reject still restores the original margins and references.
#[test]
fn compare_a_reference_and_property_final_section_change_keeps_the_original_references() {
    let original = doc_with_header("Original header.");
    let original_id = original.last_section.headers.default.unwrap();
    let revised = {
        let mut d = doc_with_header("Revised header.");
        d.last_section.margin_left = 144.0;
        d
    };
    let (mut s, r) = compare_saved("sectrefprop", original, &revised, json!({}));
    assert_eq!(r["changes"], 1, "the margin difference is one change: {r}");
    assert!(s.doc.last_section.fmt_change.is_some(), "the margin change yields w:sectPrChange");
    assert_eq!(s.doc.last_section.margin_left, 144.0, "the revised margin wins");
    assert_eq!(s.doc.last_section.headers.default, Some(original_id), "the adopted section keeps the ORIGINAL header reference");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.", "the revised header must not leak in untracked");
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.last_section.margin_left, 72.0, "reject restores the original margin");
    assert_eq!(s.doc.last_section.headers.default, Some(original_id), "reject leaves the original header reference in place");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.");
}

/// A document whose body is "A\nB" and whose first paragraph carries an embedded section
/// (`Paragraph.section`) with `margin` and a header story reading `header`. The header reference
/// is content, not a section property. An unreferenced header part is added first, so the
/// referenced header's id is not 1 — the id a revised document's own round trip would reuse — and
/// a reference that leaked the revised document's id would point at a missing part.
fn para_section_doc(margin: f32, header: &str) -> (Document, u32) {
    let mut d = Document::from_text("A\nB");
    let _ = d.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("unused", CharProps::default()))]);
    let id = d.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text(header, CharProps::default()))]);
    let p = d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let mut sec = wordcraft_doc::SectionProps { margin_left: margin, ..Default::default() };
    sec.headers.default = Some(id);
    p.section = Some(Box::new(sec));
    p.touch();
    (d, id)
}

/// A body paragraph's embedded section whose references differ but whose properties don't: a
/// reference-only difference records no `w:sectPrChange` and the result keeps the ORIGINAL
/// references (mirroring the final-section case), so the revised document's stories never leak in.
#[test]
fn compare_a_reference_only_paragraph_section_change_records_nothing() {
    let (original, original_id) = para_section_doc(72.0, "Original header.");
    let (revised, _) = para_section_doc(72.0, "Revised header.");
    let (s, r) = compare_saved("parasectref", original, &revised, json!({}));
    assert_eq!(r["changes"], 0, "a reference-only embedded-section difference is no change: {r}");
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(p.section.as_deref().is_some_and(|x| x.fmt_change.is_none()), "a reference-only embedded-section difference records no w:sectPrChange");
    assert_eq!(p.section.as_deref().and_then(|x| x.headers.default), Some(original_id), "the result keeps the ORIGINAL header reference");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.", "the result shows the original header, not the revised one");
    assert!(!s.doc.revisions.iter().any(|r| r.kind == RevisionKind::Format), "a reference-only difference records no formatting revision");
}

/// The original's header reference stays on a matched paragraph's embedded section even when no
/// formatting is compared, so the revised document's own story ids never leak in.
#[test]
fn compare_without_formatting_keeps_a_matched_paragraphs_original_section_references() {
    let (original, original_id) = para_section_doc(72.0, "Original header.");
    let (revised, _) = para_section_doc(72.0, "Revised header.");
    let (s, r) = compare_saved("parasectref_nofmt", original, &revised, json!({"formatting": false}));
    assert_eq!(r["changes"], 0, "{r}");
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let reference = p.section.as_deref().and_then(|x| x.headers.default);
    assert_eq!(reference, Some(original_id), "the result keeps the ORIGINAL header reference");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.");
}

/// A body paragraph's embedded section with a reference plus a margin change: exactly one
/// `w:sectPrChange`, the revised margin wins, but the adopted section keeps the ORIGINAL
/// references — so the revised document's stories never leak in untracked, and Reject still
/// restores the original margin and references.
#[test]
fn compare_a_reference_and_property_paragraph_section_change_keeps_the_original_references() {
    let (original, original_id) = para_section_doc(72.0, "Original header.");
    let (revised, _) = para_section_doc(144.0, "Revised header.");
    let (mut s, r) = compare_saved("parasectrefprop", original, &revised, json!({}));
    assert_eq!(r["changes"], 1, "the margin difference is one change: {r}");
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let sec = p.section.as_deref().expect("the paragraph keeps its embedded section");
    assert!(sec.fmt_change.is_some(), "the margin change yields w:sectPrChange");
    assert_eq!(sec.margin_left, 144.0, "the revised margin wins");
    assert_eq!(sec.headers.default, Some(original_id), "the adopted section keeps the ORIGINAL header reference");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.", "the revised header must not leak in untracked");
    s.run("review.rejectAll", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let sec = p.section.as_deref().expect("the paragraph keeps its embedded section");
    assert!(sec.fmt_change.is_none(), "reject drops the w:sectPrChange");
    assert_eq!(sec.margin_left, 72.0, "reject restores the original margin");
    assert_eq!(sec.headers.default, Some(original_id), "reject leaves the ORIGINAL header reference in place");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.");

    let (original, _) = para_section_doc(72.0, "Original header.");
    let (revised, _) = para_section_doc(144.0, "Revised header.");
    let (mut s, _) = compare_saved("parasectrefprop", original, &revised, json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let sec = p.section.as_deref().expect("the paragraph keeps its embedded section");
    assert_eq!(sec.margin_left, 144.0, "accept keeps the revised margin");
    assert_eq!(sec.headers.default, Some(original_id), "accept keeps the ORIGINAL header reference");
    assert!(sec.fmt_change.is_none());
}

/// A table-cell paragraph's embedded section goes through `compare_block` (a matched table's cell
/// paragraphs): the same invariants hold — one `w:sectPrChange`, the revised margin, the ORIGINAL
/// references, and Reject restores the original margin and references.
#[test]
fn compare_block_keeps_a_cell_paragraphs_original_section_references() {
    use wordcraft_doc::table::{Cell, Row, Table};
    let mut original = Document::from_text("x");
    let _ = original.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("unused", CharProps::default()))]);
    let original_id =
        original.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("Original header.", CharProps::default()))]);
    let mut revised = Document::from_text("x");
    let revised_id =
        revised.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("Revised header.", CharProps::default()))]);
    assert_ne!(original_id, revised_id, "the ids must differ, or the test can't see a leaked reference");
    let cell_para = |id: u32, margin: f32| {
        let mut p = Paragraph::with_text("A", CharProps::default());
        let mut sec = wordcraft_doc::SectionProps { margin_left: margin, ..Default::default() };
        sec.headers.default = Some(id);
        p.section = Some(Box::new(sec));
        p
    };
    let table = |sec_para: Paragraph| {
        let cell = Cell { blocks: vec![para_block(sec_para)], ..Cell::with_text("A") };
        Arc::new(Block::Table(Table { grid: vec![100.0], rows: vec![Row { cells: vec![cell], ..Default::default() }], ..Default::default() }))
    };
    let cell_section = |b: &Arc<Block>| -> wordcraft_doc::SectionProps {
        let Block::Table(t) = &**b else { panic!("expected a table") };
        t.rows[0].cells[0].blocks[0].as_para().unwrap().section.as_deref().expect("the cell paragraph carries an embedded section").clone()
    };
    let before = table(cell_para(original_id, 72.0));
    let mut after = table(cell_para(revised_id, 144.0));
    let mut revisions = Vec::new();
    crate::cmd::fmt_revisions::compare_block(&before, &mut after, 0, &mut revisions, "Reviewer", "2026-01-01T00:00:00Z");
    assert_eq!(revisions.iter().filter(|r| r.kind == RevisionKind::Format).count(), 1, "the margin change records exactly one formatting revision");
    let sec = cell_section(&after);
    assert!(sec.fmt_change.is_some(), "the cell paragraph's margin change yields w:sectPrChange");
    assert_eq!(sec.margin_left, 144.0, "the revised margin wins");
    assert_eq!(sec.headers.default, Some(original_id), "the adopted section keeps the ORIGINAL header reference");
    assert_eq!(revised.plain_text(StoryRef::Part(revised_id)), "Revised header.", "the revised header story is untouched");

    let mut blocks: Vec<Arc<Block>> = vec![after.clone()];
    crate::cmd::fmt_revisions::resolve_containers(&mut blocks, false, 0);
    let sec = cell_section(&blocks[0]);
    assert!(sec.fmt_change.is_none(), "reject drops the w:sectPrChange");
    assert_eq!(sec.margin_left, 72.0, "reject restores the original margin");
    assert_eq!(sec.headers.default, Some(original_id), "reject leaves the ORIGINAL header reference in place");
}

/// As [`compare_saved`], for a revised document already packaged as bytes: write it to a temp
/// `.docx` and Compare Documents against `original` (in memory).
fn compare_bytes(tag: &str, original: Document, bytes: &[u8], opts: Value) -> (Session, Value) {
    let path = std::env::temp_dir().join(format!("wc-compare-fmt-{}-{tag}.docx", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let mut args = opts;
    if let Value::Object(o) = &mut args {
        o.insert("path".into(), json!(path.to_string_lossy()));
    }
    let mut s = Session::new(original);
    let r = s.run("review.compare", &args).unwrap();
    let _ = std::fs::remove_file(&path);
    (s, r)
}

/// A minimal `.docx` whose one-cell table's cell paragraph carries an embedded section whose only
/// content is a `w:headerReference` to a header story reading `header`. The `.docx` writer saves
/// sections only on body-level paragraphs, so an embedded (cell) section can't be produced by a
/// save/open round trip; the fixture is written by hand to give the revised document one.
fn revised_cell_section_docx(header: &str) -> Vec<u8> {
    const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {NS}><w:body><w:tbl><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="rIdHdr"/></w:sectPr></w:pPr><w:r><w:t>A</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/></w:body></w:document>"#
    );
    let header_part =
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr {NS}><w:p><w:r><w:t>{header}</w:t></w:r></w:p></w:hdr>"#);
    let types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdHdr" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#;
    let mut z = craft_zip::Writer::new();
    for (name, bytes) in [
        ("[Content_Types].xml", types),
        ("_rels/.rels", root_rels),
        ("word/document.xml", document.as_str()),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/header1.xml", header_part.as_str()),
    ] {
        z.add(name, bytes.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    z.finish().unwrap()
}

/// A matched TABLE whose only difference is a cell paragraph's embedded-section header/footer
/// reference: end to end through `review.compare`, the reference is content, not formatting, so
/// the comparison counts no change, records no `w:sectPrChange`, and the result keeps the
/// ORIGINAL references — the revised document's story never leaks in.
#[test]
fn compare_a_reference_only_cell_section_change_records_nothing() {
    use wordcraft_doc::table::{Cell, Row, Table};
    // A one-cell table whose cell paragraph carries an embedded section referencing a header. An
    // unreferenced header is added first, so the referenced header's id differs from the revised
    // document's own header id: a leaked revised reference would point at the unused story.
    let mut original = Document::from_text("x");
    let _ = original.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("unused", CharProps::default()))]);
    let original_id =
        original.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("Original header.", CharProps::default()))]);
    let mut sec = wordcraft_doc::SectionProps::default();
    sec.headers.default = Some(original_id);
    let mut p = Paragraph::with_text("A", CharProps::default());
    p.section = Some(Box::new(sec));
    let cell = Cell { blocks: vec![para_block(p)], ..Cell::with_text("A") };
    // The imported revised table carries the reader's explicit zero cell margins
    // (`cell_margins: Some([0.0; 4])`); the in-memory original carries them too, so the
    // section reference stays the only difference, as the test intends.
    let props = wordcraft_doc::props::TableProps { cell_margins: Some([0.0; 4]), ..Default::default() };
    let t = Table { grid: vec![100.0], props, rows: vec![Row { cells: vec![cell], ..Default::default() }], ..Default::default() };
    original.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let (s, r) = compare_bytes("cellsectref", original, &revised_cell_section_docx("Revised header."), json!({}));
    assert_eq!(r["changes"], 0, "a reference-only cell-section difference is no change: {r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).expect("the matched table stays one table");
    let p = t.rows[0].cells[0].blocks[0].as_para().expect("the cell paragraph");
    let sec = p.section.as_deref().expect("the cell paragraph keeps its embedded section");
    assert!(sec.fmt_change.is_none(), "a reference-only difference records no w:sectPrChange");
    assert_eq!(sec.headers.default, Some(original_id), "the result keeps the ORIGINAL header reference");
    assert_eq!(s.doc.plain_text(StoryRef::Part(original_id)), "Original header.", "the result shows the original header, not the revised one");
    assert!(!s.doc.revisions.iter().any(|r| r.kind == RevisionKind::Format), "a reference-only difference records no formatting revision");
}

/// A nondefault→nondefault cell property change (shading A→B): the recorded original is A, not the
/// default, and Reject restores A exactly.
#[test]
fn compare_records_a_nondefault_to_nondefault_cell_change() {
    use wordcraft_doc::props::Rgb;
    let original = || table_doc(|t| t.rows[0].cells[0].props.shading = Some(Rgb(0x00, 0x80, 0x00)));
    let revised = || table_doc(|t| t.rows[0].cells[0].props.shading = Some(Rgb(0xFF, 0, 0)));
    let (mut s, r) = compare_saved("cell2", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    let ch = t.rows[0].cells[0].props.fmt_change.as_ref().expect("a nondefault→nondefault shading change yields w:tcPrChange");
    assert_eq!(ch.old.shading, Some(Rgb(0x00, 0x80, 0x00)), "the recorded original is the first shading, not the default");
    assert_eq!(t.rows[0].cells[0].props.shading, Some(Rgb(0xFF, 0, 0)), "the revised shading is in place");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].cells[0].props.shading, Some(Rgb(0x00, 0x80, 0x00)), "reject restores the original shading exactly");
}

/// An already-numbered paragraph whose alignment (not its numbering) changes: a `w:pPrChange` is
/// recorded, its stored original still carries the paragraph's numbering (the compare strip must
/// not erase it from the snapshot), and rejecting restores both alignment and numbering.
#[test]
fn compare_records_a_numbered_paragraphs_formatting_without_losing_its_numbering() {
    use wordcraft_doc::props::{Align, NumRef};
    let mut orig = Session::new(Document::from_text("Numbered."));
    let r = orig.run("list.define", &json!({"levels": [{"format": "decimal", "text": "%1."}], "apply": false})).unwrap();
    let num = r["num"].as_u64().unwrap() as u32;
    let original = {
        let p = orig.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        p.props.numbering = Some(NumRef { num, level: 0 });
        assert!(p.props.align.is_none(), "the original starts left-aligned");
        orig.doc
    };
    let revised = {
        let mut rev = Session::new(Document::from_text("Numbered."));
        let r = rev.run("list.define", &json!({"levels": [{"format": "decimal", "text": "%1."}], "apply": false})).unwrap();
        let rnum = r["num"].as_u64().unwrap() as u32;
        let p = rev.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        p.props.numbering = Some(NumRef { num: rnum, level: 0 });
        p.props.align = Some(Align::Center);
        rev.doc
    };
    let (mut s, r) = compare_saved("numalign", original, &revised, json!({}));
    assert_eq!(r["changes"], 1, "the alignment change is one change: {r}");
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let ch = p.props.fmt_change.as_ref().expect("the alignment change yields a w:pPrChange");
    assert_eq!(ch.old.numbering, Some(NumRef { num, level: 0 }), "w:pPrChange's stored original still carries the paragraph's numbering");
    assert!(ch.old.align.is_none(), "the stored original keeps the original alignment");
    assert_eq!(p.props.align, Some(Align::Center), "the revised alignment is in place");
    assert!(p.props.numbering.is_some(), "the revised numbering survives the comparison");
    s.run("review.rejectAll", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert!(p.props.fmt_change.is_none(), "reject drops the change record");
    assert!(p.props.align.is_none(), "reject restores the original alignment");
    assert_eq!(p.props.numbering, Some(NumRef { num, level: 0 }), "reject restores the original numbering");
}

/// A document whose body is one table with a 3-column grid: its first row has two "A" cells, its
/// second row `row1_extra` more (empty) cells, and the first cell can carry shading. The fixed grid
/// keeps `Table::cols` at 3 either way, so a cell-count difference in one row leaves the grid (and
/// so the match) intact.
fn grid_table_doc(row1_extra: usize, shade: bool) -> Document {
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::table::{Cell, Row, Table};
    let mut row1: Vec<Cell> = vec![Cell::with_text("A"), Cell::with_text("A")];
    row1.extend((0..row1_extra).map(|_| Cell::with_text("")));
    let mut t = Table {
        grid: vec![100.0, 100.0, 100.0],
        rows: vec![Row { cells: vec![Cell::with_text("A"), Cell::with_text("A")], ..Default::default() }, Row { cells: row1, ..Default::default() }],
        ..Default::default()
    };
    if shade {
        t.rows[0].cells[0].props.shading = Some(Rgb(0xFF, 0, 0));
    }
    let mut d = Document::from_text("x");
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    d
}

/// The table gate is per row, not all-or-nothing: a second-row cell-count difference skips only
/// that row's cells, so the first row's cell property change is still recorded, and the mismatched
/// row is left as the revised clone.
#[test]
fn compare_records_a_matching_rows_property_even_when_another_row_mismatches() {
    let original = grid_table_doc(0, false);
    let revised = grid_table_doc(1, true);
    let (s, r) = compare_saved("rowmismatch", original, &revised, json!({"whiteSpace": false}));
    assert_eq!(r["changes"], 1, "the first row's cell change is still one change: {r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[1].cells.len(), 3, "the mismatched row is kept as the revised clone");
    assert!(t.rows[0].cells[0].props.fmt_change.is_some(), "the first row's matching cell change is still recorded");
    assert!(t.rows[1].cells.iter().all(|c| c.props.fmt_change.is_none()), "the mismatched row's cells are not compared");
}

// ============================================================================================
// Property-change records: live properties carry the REVISED document's and the record's stored
// prior properties carry the BASE document's. A record whose stored prior equals the live
// properties would be vacuous (it attests a change the document does not carry), so every family
// the Recorder emits gets a discriminating test: a change is recorded, its `old` is the base,
// the live value is the revised, and Accept/Reject keep/restore the right side.
// ============================================================================================

/// A run formatting change (`w:rPrChange`): the live run is bold (revised) and the record's stored
/// original is the base (not bold). Accept keeps bold, Reject restores plain.
#[test]
fn compare_run_change_keeps_live_revised_and_record_base() {
    let original = || Document::from_text("Same words.");
    let revised = || {
        let mut d = Document::from_text("Same words.");
        d.format_range(&d.start_of(StoryRef::Body), &d.end_of(StoryRef::Body), &|c| c.bold = Some(true)).unwrap();
        d
    };
    let (s, r) = compare_saved("runfmt", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let p = s.doc.body[0].as_para().unwrap();
    let run = p.runs.iter().find(|run| run.props.fmt_change.is_some()).expect("a run formatting change yields w:rPrChange");
    assert_eq!(run.props.bold, Some(true), "live run is bold (revised)");
    let ch = run.props.fmt_change.as_ref().expect("the run carries w:rPrChange");
    assert_ne!(ch.old.bold, Some(true), "the record does not merely repeat the live (revised) formatting");
    assert_eq!(ch.old.bold, None, "the record holds the base run formatting (not bold)");

    let (mut s, _) = compare_saved("runfmt", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let p = s.doc.body[0].as_para().unwrap();
    assert!(p.runs.iter().any(|run| run.props.bold == Some(true) && run.props.fmt_change.is_none()), "accept keeps the revised bold run");

    let (mut s, _) = compare_saved("runfmt", original(), &revised(), json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    let p = s.doc.body[0].as_para().unwrap();
    assert!(p.runs.iter().all(|run| run.props.bold != Some(true)), "reject restores the base plain run");
}

/// A paragraph-mark formatting change (`w:rPrChange` on `w:pPr/w:rPr`): the live mark is bold
/// (revised) and the record's stored original is the base (not bold).
#[test]
fn compare_mark_change_keeps_live_revised_and_record_base() {
    let original = || Document::from_text("Same words.");
    let revised = || {
        let mut d = Document::from_text("Same words.");
        d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().mark.bold = Some(true);
        d
    };
    let (s, r) = compare_saved("markfmt", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.mark.bold, Some(true), "live paragraph mark is bold (revised)");
    let ch = p.mark.fmt_change.as_ref().expect("a paragraph-mark formatting change yields w:rPrChange");
    assert_eq!(ch.old.bold, None, "the record holds the base mark formatting (not bold)");

    let (mut s, _) = compare_saved("markfmt", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.body[0].as_para().unwrap().mark.bold, Some(true), "accept keeps the revised mark");

    let (mut s, _) = compare_saved("markfmt", original(), &revised(), json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.body[0].as_para().unwrap().mark.bold, None, "reject restores the base mark");
}

/// A paragraph property change (`w:pPrChange`): the live paragraph is centred (revised) and the
/// record's stored original is the base alignment (unset).
#[test]
fn compare_para_change_keeps_live_revised_and_record_base() {
    use wordcraft_doc::props::Align;
    let original = || Document::from_text("Same words.");
    let revised = || {
        let mut d = Document::from_text("Same words.");
        d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.align = Some(Align::Center);
        d
    };
    let (s, r) = compare_saved("parafmt", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    assert_eq!(p.props.align, Some(Align::Center), "live paragraph is centred (revised)");
    let ch = p.props.fmt_change.as_ref().expect("a paragraph property change yields w:pPrChange");
    assert_eq!(ch.old.align, None, "the record holds the base alignment");

    let (mut s, _) = compare_saved("parafmt", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.align, Some(Align::Center));

    let (mut s, _) = compare_saved("parafmt", original(), &revised(), json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.align, None, "reject restores the base alignment");
}

/// A row property change (`w:trPrChange`): the live row height is the revised one and the record's
/// stored original is the base (no height set).
#[test]
fn compare_row_change_keeps_live_revised_and_record_base() {
    use wordcraft_doc::props::HeightRule;
    let original = || table_doc(|_| {});
    let revised = || {
        table_doc(|t| {
            t.rows[0].props.height = Some(30.0);
            t.rows[0].props.height_rule = HeightRule::AtLeast;
        })
    };
    let (s, r) = compare_saved("rowfmt", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].props.height, Some(30.0), "live row height is revised");
    let ch = t.rows[0].props.fmt_change.as_ref().expect("a row property change yields w:trPrChange");
    assert_eq!(ch.old.height, None, "the record holds the base row height");

    let (mut s, _) = compare_saved("rowfmt", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].props.height, Some(30.0));

    let (mut s, _) = compare_saved("rowfmt", original(), &revised(), json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].props.height, None, "reject restores the base row height");
}

/// A cell property change (`w:tcPrChange`): the live cell shading is the revised one and the
/// record's stored original is the base (no shading).
#[test]
fn compare_cell_change_keeps_live_revised_and_record_base() {
    use wordcraft_doc::props::Rgb;
    let original = || table_doc(|_| {});
    let revised = || table_doc(|t| t.rows[0].cells[0].props.shading = Some(Rgb(0xFF, 0, 0)));
    let (s, r) = compare_saved("cellfmt", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].cells[0].props.shading, Some(Rgb(0xFF, 0, 0)), "live cell shading is revised");
    let ch = t.rows[0].cells[0].props.fmt_change.as_ref().expect("a cell property change yields w:tcPrChange");
    assert_eq!(ch.old.shading, None, "the record holds the base cell shading");

    let (mut s, _) = compare_saved("cellfmt", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].cells[0].props.shading, Some(Rgb(0xFF, 0, 0)));

    let (mut s, _) = compare_saved("cellfmt", original(), &revised(), json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].cells[0].props.shading, None, "reject restores the base cell shading");
}

/// A table style/alignment change (`w:tblPrChange`), the sibling of the tblLayout/margins case:
/// live table props are the revised ones, the record's stored original is the base.
#[test]
fn compare_table_change_keeps_live_revised_and_record_base() {
    use wordcraft_doc::props::Align;
    let original = || table_doc(|_| {});
    let revised = || {
        table_doc(|t| {
            t.props.style = Some("TableGrid".into());
            t.props.align = Some(Align::Center);
        })
    };
    let (s, r) = compare_saved("tblfmt", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.props.style.as_deref(), Some("TableGrid"), "live table style is revised");
    assert_eq!(t.props.align, Some(Align::Center), "live table alignment is revised");
    let ch = t.props.fmt_change.as_ref().expect("a table property change yields w:tblPrChange");
    assert_eq!(ch.old.style, None, "the record holds the base table style");
    assert_eq!(ch.old.align, None, "the record holds the base table alignment");

    let (mut s, _) = compare_saved("tblfmt", original(), &revised(), json!({}));
    s.run("review.acceptAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.props.style.as_deref(), Some("TableGrid"));

    let (mut s, _) = compare_saved("tblfmt", original(), &revised(), json!({}));
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.props.style, None, "reject restores the base table style");
    assert_eq!(t.props.align, None, "reject restores the base table alignment");
}

/// The final section's property change (`w:sectPrChange`): live section props are the revised ones,
/// the record's stored original is the base (default margin/page), and Accept/Reject agree.
#[test]
fn compare_final_section_change_keeps_live_revised_and_record_base() {
    let original = || Document::from_text("Same text.");
    let revised = || {
        let mut d = Document::from_text("Same text.");
        d.last_section.margin_left = 144.0;
        d
    };
    let (s, r) = compare_saved("sectfmt", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    assert_eq!(s.doc.last_section.margin_left, 144.0, "live final section carries the revised margin");
    let ch = s.doc.last_section.fmt_change.as_ref().expect("a final-section change yields w:sectPrChange");
    assert_eq!(ch.old.margin_left, 72.0, "the record holds the base final-section margin");
}

/// A paragraph-embedded section change (`w:sectPrChange` inside `w:pPr`): live section props are
/// the revised ones, the record's stored original is the base.
#[test]
fn compare_paragraph_section_change_keeps_live_revised_and_record_base() {
    let doc = |margin: f32| {
        let mut d = Document::from_text("A\nB");
        let p = d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        p.section = Some(Box::new(wordcraft_doc::SectionProps { margin_left: margin, ..Default::default() }));
        p.touch();
        d
    };
    let (s, r) = compare_saved("parasectfmt", doc(72.0), &doc(144.0), json!({}));
    assert_eq!(r["changes"], 1, "{r}");
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let sec = p.section.as_deref().expect("the paragraph keeps its embedded section");
    assert_eq!(sec.margin_left, 144.0, "live embedded section carries the revised margin");
    let ch = sec.fmt_change.as_ref().expect("a paragraph-section change yields w:sectPrChange");
    assert_eq!(ch.old.margin_left, 72.0, "the record holds the base embedded-section margin");
}

/// Hostile input: the REVISED table already carries another author's `w:tblPrChange` on a property
/// whose live value matches the original. Compare must clear the foreign record at adoption (its
/// `rev` index belongs to the revised document's revision list, not the result's), keep the live
/// properties untouched, and record zero changes so `review.rejectAll` preserves the original.
#[test]
fn compare_clears_a_prior_table_change_record_when_props_match() {
    use wordcraft_doc::props::{PropChange, TableProps};
    let original = || table_doc(|_| {});
    let revised = || {
        let mut d = table_doc(|t| {
            t.props.fmt_change = PropChange::boxed(0, TableProps { style: Some("PriorStyle".into()), ..Default::default() });
        });
        d.revisions.push(wordcraft_doc::Revision {
            kind: RevisionKind::Format,
            author: "Prior Author".into(),
            date: "2020-01-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        });
        d
    };
    let (mut s, r) = compare_saved("hostileprior", original(), &revised(), json!({}));
    assert_eq!(r["changes"], 0, "matching live props with only a foreign prior record is zero changes: {r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.props.fmt_change.is_none(), "the revised table's foreign w:tblPrChange is cleared at adoption");
    assert!(t.props.style.is_none(), "the live props are preserved");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.props.style.is_none(), "rejectAll preserves the original table style");
}

/// Hostile input: the revised table carries another author's `w:tblPrChange` while a DIFFERENT
/// property (a cell's shading) is the real difference. The foreign table record is cleared at
/// adoption, and Compare's own new `w:tcPrChange` is non-vacuous: its `rev` resolves to Compare's
/// Format revision, its stored original is the BASE, and the live cell carries the revised shading.
#[test]
fn compare_new_change_beside_a_prior_change_record_stays_non_vacuous() {
    use wordcraft_doc::props::{PropChange, Rgb, TableProps};
    let original = || table_doc(|_| {});
    let revised = || {
        let mut d = table_doc(|t| {
            t.props.fmt_change = PropChange::boxed(0, TableProps { style: Some("PriorStyle".into()), ..Default::default() });
            t.rows[0].cells[1].props.shading = Some(Rgb(0, 128, 0));
        });
        d.revisions.push(wordcraft_doc::Revision {
            kind: RevisionKind::Format,
            author: "Prior Author".into(),
            date: "2020-01-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        });
        d
    };
    let (mut s, r) = compare_saved("hostilenew", original(), &revised(), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 1, "the cell shading is the one new change: {r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.props.fmt_change.is_none(), "the revised table's foreign w:tblPrChange is cleared at adoption");
    let ch = t.rows[0].cells[1].props.fmt_change.as_ref().expect("the new cell shading yields w:tcPrChange");
    let rev = s.doc.revisions.get(ch.rev as usize).expect("Compare's fmt_change rev resolves in result.revisions");
    assert_eq!(rev.kind, RevisionKind::Format);
    assert_eq!(rev.author, "Comparer");
    assert_eq!(ch.old.shading, None, "the new record holds the BASE shading, not the live revised one");
    assert_eq!(t.rows[0].cells[1].props.shading, Some(Rgb(0, 128, 0)), "the live cell carries the revised shading");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert!(t.props.style.is_none(), "rejectAll does not apply the cleared foreign table record");
    assert_eq!(t.rows[0].cells[1].props.shading, None, "rejectAll restores the base cell shading");
}

/// Save `revised` in native `.wcraft.json` format (preserving every model field such as
/// `RowProps::exceptions.fmt_change`, `CellPicture`, and deep nesting) and Compare Documents
/// against `original`.
fn compare_saved_json(tag: &str, original: Document, revised: &Document, opts: Value) -> (Session, Value) {
    let path = std::env::temp_dir().join(format!("wc-compare-fmt-{}-{tag}.wcraft.json", std::process::id()));
    crate::io::save_path(&path, revised).unwrap();
    let mut args = opts;
    if let Value::Object(o) = &mut args {
        o.insert("path".into(), json!(path.to_string_lossy()));
    }
    let mut s = Session::new(original);
    let r = s.run("review.compare", &args).unwrap();
    let _ = std::fs::remove_file(&path);
    (s, r)
}

/// When Compare itself records a property change on a table element that already carried a
/// pre-existing revised-side `fmt_change`, Compare's own record replaces the foreign one: its
/// `rev` resolves to Compare's Format revision and its `old` holds the base properties.
#[test]
fn compare_replaces_revised_prior_table_fmt_change_when_property_differs() {
    use wordcraft_doc::props::{Align, PropChange, TableProps};
    let original = || table_doc(|t| t.props.align = Some(Align::Left));
    let revised = || {
        let mut d = table_doc(|t| {
            t.props.align = Some(Align::Center);
            t.props.fmt_change =
                PropChange::boxed(0, TableProps { align: Some(Align::Right), style: Some("PriorStyle".into()), ..Default::default() });
        });
        d.revisions.push(wordcraft_doc::Revision {
            kind: RevisionKind::Format,
            author: "Prior".into(),
            date: "2020-01-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        });
        d
    };
    let (s, r) = compare_saved("replace_prior_tbl", original(), &revised(), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 1, "{r}");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.props.align, Some(Align::Center), "live alignment is revised");
    let ch = t.props.fmt_change.as_ref().expect("Compare records w:tblPrChange");
    let rev = s.doc.revisions.get(ch.rev as usize).expect("rev resolves in result.revisions");
    assert_eq!(rev.kind, RevisionKind::Format);
    assert_eq!(rev.author, "Comparer");
    assert_eq!(ch.old.align, Some(Align::Left), "old holds base align, not Prior's Right");
    assert!(ch.old.style.is_none(), "old holds base style, not Prior's PriorStyle");

    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = rejected.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t_rej.props.align, Some(Align::Left));
    assert!(t_rej.props.style.is_none());

    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let t_acc = accepted.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t_acc.props.align, Some(Align::Center));
    assert!(t_acc.props.fmt_change.is_none());
}

/// Matched-table keep-revised path (`compare_block`): pre-existing `fmt_change` records on
/// per-row `exceptions` (`w:tblPrEx`) and on nested tables (including deeper than `MAX_DEPTH`)
/// are cleared without altering visible properties, and a real change on `exceptions` produces a
/// clean `w:trPrChange` whose `old.exceptions` has no stale `fmt_change`.
#[test]
fn compare_clears_prior_fmt_changes_in_nested_tables_and_row_exceptions() {
    use wordcraft_doc::props::{Align, CellProps, PropChange, Rgb, RowProps, TableProps};
    use wordcraft_doc::table::{Cell, Row, Table};
    let green = Rgb(0, 0x80, 0);
    let red = Rgb(0xFF, 0, 0);
    let blue = Rgb(0, 0, 0xFF);

    let build_nested = |depth: usize, with_foreign: bool, ex_shading: Rgb| -> Document {
        let mut inner = Table {
            grid: vec![50.0],
            props: TableProps {
                align: Some(Align::Center),
                fmt_change: with_foreign.then(|| PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() })).flatten(),
                ..Default::default()
            },
            rows: vec![Row {
                props: RowProps {
                    fmt_change: with_foreign.then(|| PropChange::boxed(0, RowProps { cant_split: true, ..Default::default() })).flatten(),
                    ..Default::default()
                },
                cells: vec![Cell {
                    props: CellProps {
                        span: 1,
                        shading: Some(green),
                        fmt_change: with_foreign.then(|| PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() })).flatten(),
                        ..Default::default()
                    },
                    blocks: vec![para_block(Paragraph::with_text("leaf", CharProps::default()))],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        for _ in 0..depth {
            inner = Table {
                grid: vec![100.0],
                rows: vec![Row {
                    cells: vec![Cell {
                        props: CellProps { span: 1, ..Default::default() },
                        blocks: vec![Arc::new(Block::Table(inner)), para_block(Paragraph::new())],
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };
        }
        inner.rows[0].props.exceptions = Some(Box::new(TableProps {
            shading: Some(ex_shading),
            fmt_change: with_foreign.then(|| PropChange::boxed(0, TableProps { shading: Some(blue), ..Default::default() })).flatten(),
            ..Default::default()
        }));
        let mut d = Document::from_text("x");
        d.body = vec![Arc::new(Block::Table(inner)), para_block(Paragraph::new())];
        if with_foreign {
            d.revisions.push(wordcraft_doc::Revision {
                kind: RevisionKind::Format,
                author: "Prior".into(),
                date: "2020-01-01T00:00:00Z".into(),
                date_utc: None,
                move_name: None,
            });
        }
        d
    };

    // Depth deeper than `MAX_DEPTH` (18 > 16), matching visible properties: zero changes, all cleared.
    let deep = crate::cmd::fmt_revisions::MAX_DEPTH + 2;
    let (s, r) =
        compare_saved_json("deep_nested_clear", build_nested(deep, false, green), &build_nested(deep, true, green), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 0, "matching visible props with deep foreign records is zero changes: {r}");
    let mut cur = s.doc.body[0].as_table().unwrap();
    let ex = cur.rows[0].props.exceptions.as_deref().expect("visible row exceptions survive");
    assert_eq!(ex.shading, Some(green), "visible row exception shading is untouched");
    assert!(ex.fmt_change.is_none(), "foreign row exception fmt_change is cleared");
    assert!(cur.rows[0].props.fmt_change.is_none());
    for _ in 0..deep {
        cur = cur.rows[0].cells[0].blocks[0].as_table().unwrap();
    }
    assert!(cur.props.fmt_change.is_none(), "deep nested table fmt_change is cleared past MAX_DEPTH");
    assert!(cur.rows[0].props.fmt_change.is_none(), "deep nested row fmt_change is cleared past MAX_DEPTH");
    assert!(cur.rows[0].cells[0].props.fmt_change.is_none(), "deep nested cell fmt_change is cleared past MAX_DEPTH");
    assert_eq!(cur.props.align, Some(Align::Center), "deep nested visible table align is preserved");
    assert_eq!(cur.rows[0].cells[0].props.shading, Some(green), "deep nested visible cell shading is preserved");

    // Shallow table where row `exceptions` shading actually changes (green -> red): Compare records
    // a clean `w:trPrChange` with `old.exceptions.fmt_change == None`, and Reject restores green.
    let (mut s, r) = compare_saved_json("row_ex_change", build_nested(1, false, green), &build_nested(1, true, red), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 1, "changed row exception shading is one change: {r}");
    let t = s.doc.body[0].as_table().unwrap();
    let ex = t.rows[0].props.exceptions.as_deref().unwrap();
    assert_eq!(ex.shading, Some(red));
    assert!(ex.fmt_change.is_none(), "live row exception carries no foreign fmt_change");
    let ch = t.rows[0].props.fmt_change.as_ref().expect("changed row exception yields w:trPrChange");
    let rev = s.doc.revisions.get(ch.rev as usize).expect("rev resolves");
    assert_eq!(rev.kind, RevisionKind::Format);
    assert_eq!(rev.author, "Comparer");
    let old_ex = ch.old.exceptions.as_deref().expect("old holds original exceptions");
    assert_eq!(old_ex.shading, Some(green));
    assert!(old_ex.fmt_change.is_none(), "old.exceptions carries no foreign fmt_change");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = s.doc.body[0].as_table().unwrap();
    assert_eq!(t_rej.rows[0].props.exceptions.as_deref().and_then(|e| e.shading), Some(green), "rejectAll restores original exception shading");
}

/// `diff_table` cell-diff path (triggered when cell media differs): pre-existing `fmt_change`
/// records on the outer table/row/exceptions/cell AND on a nested table inside an UNCHANGED cell
/// are cleared, while Compare's own property change on a changed cell is recorded cleanly.
#[test]
fn compare_clears_prior_fmt_changes_in_diff_table_including_unchanged_cells() {
    use wordcraft_doc::props::{Align, CellPicture, CellProps, PropChange, Rgb, RowProps, TableProps};
    use wordcraft_doc::table::{Cell, Row, Table};
    let green = Rgb(0, 0x80, 0);
    let red = Rgb(0xFF, 0, 0);
    let blue = Rgb(0, 0, 0xFF);

    let make_doc = |pic_bytes: &[u8], cell10_shading: Option<Rgb>, foreign_on_nested: bool, foreign_on_outer: bool| -> Document {
        let mut d = Document::from_text("x");
        let media = d.add_media(pic_bytes.to_vec(), "png");
        let nested = Table {
            grid: vec![40.0],
            props: TableProps {
                align: Some(Align::Center),
                fmt_change: foreign_on_nested.then(|| PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() })).flatten(),
                ..Default::default()
            },
            rows: vec![Row {
                props: RowProps {
                    exceptions: Some(Box::new(TableProps {
                        shading: Some(green),
                        fmt_change: foreign_on_nested
                            .then(|| PropChange::boxed(0, TableProps { shading: Some(blue), ..Default::default() }))
                            .flatten(),
                        ..Default::default()
                    })),
                    fmt_change: foreign_on_nested.then(|| PropChange::boxed(0, RowProps { cant_split: true, ..Default::default() })).flatten(),
                    ..Default::default()
                },
                cells: vec![Cell {
                    props: CellProps {
                        span: 1,
                        shading: Some(green),
                        fmt_change: foreign_on_nested
                            .then(|| PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() }))
                            .flatten(),
                        ..Default::default()
                    },
                    blocks: vec![para_block(Paragraph::with_text("inner", CharProps::default()))],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut cell00 = Cell::with_text("A");
        cell00.props.picture = Some(Box::new(CellPicture { media, size: [10.0, 10.0], ..Default::default() }));
        let cell01 = Cell {
            props: CellProps { span: 1, ..Default::default() },
            blocks: vec![Arc::new(Block::Table(nested)), para_block(Paragraph::new())],
            ..Default::default()
        };
        let mut cell10 = Cell::with_text("B");
        cell10.props.shading = cell10_shading;
        if foreign_on_outer {
            cell10.props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() });
        }
        let mut cell11 = Cell::with_text("C");
        if foreign_on_outer {
            cell11.props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() });
        }
        let outer = Table {
            grid: vec![100.0, 100.0],
            props: TableProps {
                align: Some(Align::Center),
                fmt_change: foreign_on_outer.then(|| PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() })).flatten(),
                ..Default::default()
            },
            rows: vec![
                Row {
                    props: RowProps {
                        exceptions: Some(Box::new(TableProps {
                            shading: Some(green),
                            fmt_change: foreign_on_outer
                                .then(|| PropChange::boxed(0, TableProps { shading: Some(blue), ..Default::default() }))
                                .flatten(),
                            ..Default::default()
                        })),
                        fmt_change: foreign_on_outer.then(|| PropChange::boxed(0, RowProps { cant_split: true, ..Default::default() })).flatten(),
                        ..Default::default()
                    },
                    cells: vec![cell00, cell01],
                    ..Default::default()
                },
                Row { cells: vec![cell10, cell11], ..Default::default() },
            ],
            ..Default::default()
        };
        d.body = vec![Arc::new(Block::Table(outer)), para_block(Paragraph::new())];
        if foreign_on_nested || foreign_on_outer {
            d.revisions.push(wordcraft_doc::Revision {
                kind: RevisionKind::Format,
                author: "Prior".into(),
                date: "2020-01-01T00:00:00Z".into(),
                date_utc: None,
                move_name: None,
            });
        }
        d
    };

    // Case 1: Only the revised side carries foreign `fmt_change` records on the nested table in
    // cell[0][1] (`ca.blocks != cb.blocks`, routing through `diff_blocks` -> `diff_matched_table`).
    // All foreign records on both outer and nested tables must be cleared while cell[1][0]'s real
    // shading change is recorded cleanly.
    let original = make_doc(b"img-orig", None, false, false);
    let revised = make_doc(b"img-rev", Some(red), true, true);
    let (mut s, r) = compare_saved_json("diff_table_rev_foreign", original, &revised, json!({"author": "Comparer"}));
    assert!(r["changes"].as_u64().unwrap_or(0) >= 2, "media + cell shading changes recorded: {r}");
    let t = s.doc.body[0].as_table().unwrap();
    assert!(t.props.fmt_change.is_none(), "outer table foreign fmt_change cleared");
    assert!(t.rows[0].props.fmt_change.is_none(), "outer row foreign fmt_change cleared");
    assert!(t.rows[0].props.exceptions.as_deref().unwrap().fmt_change.is_none(), "outer row exception foreign fmt_change cleared");
    assert_eq!(t.rows[0].props.exceptions.as_deref().unwrap().shading, Some(green), "outer row exception visible shading kept");
    assert!(t.rows[1].cells[1].props.fmt_change.is_none(), "unchanged outer cell foreign fmt_change cleared");

    // Cell[1][0] had a real shading change: Compare's record replaced the foreign one.
    let ch10 = t.rows[1].cells[0].props.fmt_change.as_ref().expect("changed cell[1][0] has Compare w:tcPrChange");
    let rev = s.doc.revisions.get(ch10.rev as usize).expect("rev resolves");
    assert_eq!(rev.kind, RevisionKind::Format);
    assert_eq!(rev.author, "Comparer");
    assert_eq!(ch10.old.shading, None, "old shading is base None, not Prior's blue");

    // Revised-only foreign records on cell[0][1]'s nested table must be cleared.
    let nested = t.rows[0].cells[1].blocks[0].as_table().unwrap();
    assert!(nested.props.fmt_change.is_none(), "revised-only nested table fmt_change cleared");
    assert!(nested.rows[0].props.fmt_change.is_none(), "revised-only nested row fmt_change cleared");
    assert!(nested.rows[0].props.exceptions.as_deref().unwrap().fmt_change.is_none(), "revised-only nested row exception fmt_change cleared");
    assert!(nested.rows[0].cells[0].props.fmt_change.is_none(), "revised-only nested cell fmt_change cleared");
    assert_eq!(nested.props.align, Some(Align::Center));
    assert_eq!(nested.rows[0].cells[0].props.shading, Some(green));

    s.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = s.doc.body[0].as_table().unwrap();
    assert_eq!(t_rej.props.align, Some(Align::Center));
    assert_eq!(t_rej.rows[1].cells[0].props.shading, None);
    let nested_rej = t_rej.rows[0].cells[1].blocks[0].as_table().unwrap();
    assert_eq!(nested_rej.props.align, Some(Align::Center));
    assert_eq!(nested_rej.rows[0].cells[0].props.shading, Some(green));

    // Case 2: Both original and revised carry the EXACT same nested table in cell[0][1]
    // (`ca.blocks == cb.blocks`), including a valid original-side pending formatting record at
    // rev=0 ("Prior"). Compare reuses `ca.blocks` so that valid original record is preserved and
    // Reject All restores its prior formatting.
    let orig_shared = make_doc(b"img-orig", None, true, false);
    let rev_shared = make_doc(b"img-rev", Some(red), true, true);
    let (mut s_eq, _) = compare_saved_json("diff_table_equal_cell", orig_shared, &rev_shared, json!({"author": "Comparer"}));
    let nested_eq = s_eq.doc.body[0].as_table().unwrap().rows[0].cells[1].blocks[0].as_table().unwrap();
    let ch_tbl = nested_eq.props.fmt_change.as_ref().expect("unchanged cell reuses ca.blocks and keeps original table fmt_change");
    assert_eq!(s_eq.doc.revisions.get(ch_tbl.rev as usize).map(|r| r.author.as_str()), Some("Prior"));
    assert!(nested_eq.rows[0].props.fmt_change.is_some(), "original nested row fmt_change preserved");
    assert!(nested_eq.rows[0].cells[0].props.fmt_change.is_some(), "original nested cell fmt_change preserved");

    s_eq.run("review.rejectAll", &json!({})).unwrap();
    let nested_eq_rej = s_eq.doc.body[0].as_table().unwrap().rows[0].cells[1].blocks[0].as_table().unwrap();
    assert_eq!(nested_eq_rej.props.align, Some(Align::Right), "rejectAll restores original nested table's pending prior alignment");
    assert_eq!(nested_eq_rej.rows[0].cells[0].props.shading, Some(blue), "rejectAll restores original nested cell's pending prior shading");
}

/// Original-side pending table/row/cell `fmt_change` records:
/// 1. Matched keep-revised (`compare_block`): not copied onto the result when live props match.
/// 2. Fallback keep-original (`diff_matched_table` incompatible grid): preserved on the kept
///    original table because its `rev` indices still index `result.revisions`.
/// 3. Deleted original + inserted revised (`mark_block`): preserved on the deleted original table
///    so Reject All can restore both the table and its prior formatting, while cleared on the
///    inserted revised table so foreign revision indices never leak.
#[test]
fn compare_clears_base_side_prior_table_fmt_changes_on_matched_fallback_and_deleted_tables() {
    use wordcraft_doc::props::{Align, CellPicture, CellProps, PropChange, Rgb, RowProps, TableProps};
    use wordcraft_doc::table::{Cell, Row, Table};
    let red = Rgb(0xFF, 0, 0);
    let blue = Rgb(0, 0, 0xFF);

    let add_prior = |d: &mut Document, author: &str| {
        d.revisions.push(wordcraft_doc::Revision {
            kind: RevisionKind::Format,
            author: author.into(),
            date: "2020-01-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        });
    };

    // 1. Matched table (keep-revised): base has prior fmt_change, revised is clean with same live props.
    let mut orig_matched = table_doc(|t| {
        t.props.align = Some(Align::Center);
        t.props.fmt_change = PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() });
        t.rows[0].props.fmt_change = PropChange::boxed(0, RowProps { cant_split: true, ..Default::default() });
        t.rows[0].cells[0].props.shading = Some(red);
        t.rows[0].cells[0].props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() });
    });
    add_prior(&mut orig_matched, "BasePrior");
    let rev_matched = table_doc(|t| {
        t.props.align = Some(Align::Center);
        t.rows[0].cells[0].props.shading = Some(red);
    });
    let (s, r) = compare_saved_json("base_matched", orig_matched, &rev_matched, json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 0, "matching visible props with base-only prior records is zero changes: {r}");
    let t = s.doc.body[0].as_table().unwrap();
    assert!(t.props.fmt_change.is_none(), "base table fmt_change not copied to result");
    assert!(t.rows[0].props.fmt_change.is_none(), "base row fmt_change not copied to result");
    assert!(t.rows[0].cells[0].props.fmt_change.is_none(), "base cell fmt_change not copied to result");

    // 2. Fallback table (kept from ORIGINAL because media differs and grid widths differ):
    //    original-side pending fmt_change records remain intact and rejectable.
    let mut orig_fb = Document::from_text("x");
    let m1 = orig_fb.add_media(b"pic1".to_vec(), "png");
    let mut c1 = Cell::with_text("A");
    c1.props.picture = Some(Box::new(CellPicture { media: m1, size: [10.0, 10.0], ..Default::default() }));
    c1.props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() });
    let t_orig_fb = Table {
        grid: vec![100.0],
        props: TableProps {
            align: Some(Align::Center),
            fmt_change: PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() }),
            ..Default::default()
        },
        rows: vec![Row {
            props: RowProps { fmt_change: PropChange::boxed(0, RowProps { cant_split: true, ..Default::default() }), ..Default::default() },
            cells: vec![c1],
            ..Default::default()
        }],
        ..Default::default()
    };
    orig_fb.body = vec![Arc::new(Block::Table(t_orig_fb)), para_block(Paragraph::new())];
    add_prior(&mut orig_fb, "BasePrior");

    let mut rev_fb = Document::from_text("x");
    let m2 = rev_fb.add_media(b"pic2".to_vec(), "png");
    let mut c2 = Cell::with_text("A");
    c2.props.picture = Some(Box::new(CellPicture { media: m2, size: [10.0, 10.0], ..Default::default() }));
    let t_rev_fb = Table {
        grid: vec![150.0], // Incompatible grid forces fallback keeping ORIGINAL table.
        rows: vec![Row { cells: vec![c2], ..Default::default() }],
        ..Default::default()
    };
    rev_fb.body = vec![Arc::new(Block::Table(t_rev_fb)), para_block(Paragraph::new())];
    let (mut s, r) = compare_saved_json("base_fallback", orig_fb, &rev_fb, json!({"author": "Comparer"}));
    assert!(r["notHonoured"].as_array().is_some_and(|a| a.iter().any(|v| v == "tables")), "fallback path was taken: {r}");
    let t = s.doc.body[0].as_table().unwrap();
    assert_eq!(t.props.align, Some(Align::Center), "kept original visible align preserved");
    let fb_tbl_ch = t.props.fmt_change.as_ref().expect("fallback kept-original table fmt_change preserved");
    assert_eq!(s.doc.revisions.get(fb_tbl_ch.rev as usize).map(|r| r.author.as_str()), Some("BasePrior"));
    assert!(t.rows[0].props.fmt_change.is_some(), "fallback kept-original row fmt_change preserved");
    assert!(t.rows[0].cells[0].props.fmt_change.is_some(), "fallback kept-original cell fmt_change preserved");
    s.run("review.rejectAll", &json!({})).unwrap();
    let t_fb_rej = s.doc.body[0].as_table().unwrap();
    assert_eq!(t_fb_rej.props.align, Some(Align::Right), "rejectAll restores original fallback table's pending align");
    assert_eq!(t_fb_rej.rows[0].cells[0].props.shading, Some(blue), "rejectAll restores original fallback cell's pending shading");

    // 3. Deleted original + inserted revised table (`mark_block` path, triggered by text change):
    //    deleted original preserves its valid pending records; inserted revised clears its foreign ones.
    let mut orig_del = table_doc(|t| {
        t.props.align = Some(Align::Center);
        t.props.fmt_change = PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() });
        t.rows[0].props.fmt_change = PropChange::boxed(0, RowProps { cant_split: true, ..Default::default() });
        t.rows[0].cells[0].props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() });
    });
    add_prior(&mut orig_del, "BasePrior");
    let mut rev_ins = table_doc(|t| {
        t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("CHANGED", CharProps::default()))];
        t.props.fmt_change = PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() });
        t.rows[0].props.fmt_change = PropChange::boxed(0, RowProps { cant_split: true, ..Default::default() });
        t.rows[0].cells[0].props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() });
    });
    add_prior(&mut rev_ins, "RevPrior");
    let (mut s, _) = compare_saved_json("del_ins_clear", orig_del, &rev_ins, json!({"author": "Comparer"}));
    let tables: Vec<&Table> = s.doc.body.iter().filter_map(|b| b.as_table()).collect();
    assert_eq!(tables.len(), 2, "deleted original and inserted revised tables");
    // tables[0] is the deleted ORIGINAL table: its valid BasePrior records are preserved.
    let del_ch = tables[0].props.fmt_change.as_ref().expect("deleted original table keeps pending fmt_change");
    assert_eq!(s.doc.revisions.get(del_ch.rev as usize).map(|r| r.author.as_str()), Some("BasePrior"));
    assert!(tables[0].rows[0].props.fmt_change.is_some(), "deleted original row keeps pending fmt_change");
    assert!(tables[0].rows[0].cells[0].props.fmt_change.is_some(), "deleted original cell keeps pending fmt_change");
    // tables[1] is the inserted REVISED table: its foreign RevPrior records are cleared.
    assert!(tables[1].props.fmt_change.is_none(), "inserted revised table fmt_change cleared");
    assert!(tables[1].rows[0].props.fmt_change.is_none(), "inserted revised row fmt_change cleared");
    assert!(tables[1].rows[0].cells[0].props.fmt_change.is_none(), "inserted revised cell fmt_change cleared");

    // Reject All restores the deleted original table's content AND rejects its pending BasePrior
    // formatting, while the inserted revised table's foreign records do not apply.
    s.run("review.rejectAll", &json!({})).unwrap();
    let rej_tables: Vec<&Table> = s.doc.body.iter().filter_map(|b| b.as_table()).collect();
    assert_eq!(rej_tables[0].rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "A");
    assert_eq!(rej_tables[0].props.align, Some(Align::Right), "rejectAll also restores original table's pending prior alignment");
    assert_eq!(rej_tables[0].rows[0].cells[0].props.shading, Some(blue));
    if let Some(ins_t) = rej_tables.get(1) {
        assert_eq!(ins_t.rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "");
        assert!(ins_t.props.align.is_none(), "cleared foreign fmt_change on inserted table must not apply on rejectAll");
        assert!(ins_t.rows[0].cells[0].props.shading.is_none());
    }
}

// ============================================================================================
// Probe (#5571): revised-side pre-existing property-change identity and Reject behavior.
// ============================================================================================

/// Probe (#5571): an ordinary revised document whose table already carries a pre-existing
/// `w:tblPrChange` from "Prior", while its live (stripped) properties match the original.
/// Compare must not expose the foreign record with a dangling or misbound revision index,
/// `review.rejectAll` must preserve the original table properties, and `review.acceptAll`
/// must keep the revised visible properties.
#[test]
fn compare_revised_table_prior_property_change_identity_and_reject() {
    use wordcraft_doc::props::{Align, PropChange, TableProps};
    let original = || table_doc(|t| t.props.align = Some(Align::Center));
    let revised = || {
        let mut d = table_doc(|t| {
            t.props.align = Some(Align::Center);
            t.props.fmt_change =
                PropChange::boxed(0, TableProps { align: Some(Align::Right), style: Some("PriorStyle".into()), ..Default::default() });
        });
        d.revisions.push(wordcraft_doc::Revision {
            kind: RevisionKind::Format,
            author: "Prior".into(),
            date: "2020-01-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        });
        d
    };

    let (s, r) = compare_saved("probe_tbl_prior", original(), &revised(), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 0, "stripped properties match original: compare records no change: {r}");

    let mut violations = Vec::new();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if let Some(ch) = t.props.fmt_change.as_ref() {
        let resolved = s.doc.revisions.get(ch.rev as usize);
        let valid_prior = resolved.is_some_and(|rev| rev.author == "Prior" && rev.kind == RevisionKind::Format);
        if !valid_prior {
            violations.push(format!(
                "identity: surviving table fmt_change has rev={}, resolving in result.revisions (len={}) to {:?} instead of Format by \"Prior\"",
                ch.rev,
                s.doc.revisions.len(),
                resolved,
            ));
        }
    }

    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = rejected.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_rej.props.align != Some(Align::Center) || t_rej.props.style.is_some() {
        violations.push(format!(
            "rejectAll: expected original table props (align=Some(Center), style=None), got align={:?}, style={:?}",
            t_rej.props.align, t_rej.props.style,
        ));
    }

    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let t_acc = accepted.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_acc.props.align != Some(Align::Center) || t_acc.props.style.is_some() {
        violations.push(format!(
            "acceptAll: expected revised table props (align=Some(Center), style=None), got align={:?}, style={:?}",
            t_acc.props.align, t_acc.props.style,
        ));
    }

    assert!(violations.is_empty(), "table prior fmt_change probe failed:\n{}", violations.join("\n"));
}

/// Probe (#5571): an ordinary revised document whose row already carries a pre-existing
/// `w:trPrChange` from "Prior", while its live (stripped) properties match the original.
#[test]
fn compare_revised_row_prior_property_change_identity_and_reject() {
    use wordcraft_doc::props::{HeightRule, PropChange, RowProps};
    let original = || {
        table_doc(|t| {
            t.rows[0].props.height = Some(30.0);
            t.rows[0].props.height_rule = HeightRule::AtLeast;
        })
    };
    let revised = || {
        let mut d = table_doc(|t| {
            t.rows[0].props.height = Some(30.0);
            t.rows[0].props.height_rule = HeightRule::AtLeast;
            t.rows[0].props.fmt_change =
                PropChange::boxed(0, RowProps { height: Some(12.0), height_rule: HeightRule::Exact, cant_split: true, ..Default::default() });
        });
        d.revisions.push(wordcraft_doc::Revision {
            kind: RevisionKind::Format,
            author: "Prior".into(),
            date: "2020-01-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        });
        d
    };

    let (s, r) = compare_saved("probe_row_prior", original(), &revised(), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 0, "stripped properties match original: compare records no change: {r}");

    let mut violations = Vec::new();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if let Some(ch) = t.rows[0].props.fmt_change.as_ref() {
        let resolved = s.doc.revisions.get(ch.rev as usize);
        let valid_prior = resolved.is_some_and(|rev| rev.author == "Prior" && rev.kind == RevisionKind::Format);
        if !valid_prior {
            violations.push(format!(
                "identity: surviving row fmt_change has rev={}, resolving in result.revisions (len={}) to {:?} instead of Format by \"Prior\"",
                ch.rev,
                s.doc.revisions.len(),
                resolved,
            ));
        }
    }

    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = rejected.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_rej.rows[0].props.height != Some(30.0) || t_rej.rows[0].props.cant_split {
        violations.push(format!(
            "rejectAll: expected original row props (height=Some(30.0), cant_split=false), got height={:?}, height_rule={:?}, cant_split={}",
            t_rej.rows[0].props.height, t_rej.rows[0].props.height_rule, t_rej.rows[0].props.cant_split,
        ));
    }

    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let t_acc = accepted.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_acc.rows[0].props.height != Some(30.0) || t_acc.rows[0].props.cant_split {
        violations.push(format!(
            "acceptAll: expected revised row props (height=Some(30.0), cant_split=false), got height={:?}, cant_split={}",
            t_acc.rows[0].props.height, t_acc.rows[0].props.cant_split,
        ));
    }

    assert!(violations.is_empty(), "row prior fmt_change probe failed:\n{}", violations.join("\n"));
}

/// Probe (#5571): an ordinary revised document whose cell already carries a pre-existing
/// `w:tcPrChange` from "Prior" (shading was blue, is now red), while its live (stripped)
/// properties match the original (red shading).
#[test]
fn compare_revised_cell_prior_property_change_identity_and_reject() {
    use wordcraft_doc::props::{CellProps, PropChange, Rgb};
    let red = Rgb(0xFF, 0, 0);
    let blue = Rgb(0, 0, 0xFF);
    let original = || table_doc(|t| t.rows[0].cells[0].props.shading = Some(red));
    let revised = || {
        let mut d = table_doc(|t| {
            t.rows[0].cells[0].props.shading = Some(red);
            t.rows[0].cells[0].props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(blue), ..Default::default() });
        });
        d.revisions.push(wordcraft_doc::Revision {
            kind: RevisionKind::Format,
            author: "Prior".into(),
            date: "2020-01-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        });
        d
    };

    let (s, r) = compare_saved("probe_cell_prior", original(), &revised(), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 0, "stripped properties match original: compare records no change: {r}");

    let mut violations = Vec::new();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if let Some(ch) = t.rows[0].cells[0].props.fmt_change.as_ref() {
        let resolved = s.doc.revisions.get(ch.rev as usize);
        let valid_prior = resolved.is_some_and(|rev| rev.author == "Prior" && rev.kind == RevisionKind::Format);
        if !valid_prior {
            violations.push(format!(
                "identity: surviving cell fmt_change has rev={}, resolving in result.revisions (len={}) to {:?} instead of Format by \"Prior\"",
                ch.rev,
                s.doc.revisions.len(),
                resolved,
            ));
        }
    }

    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = rejected.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_rej.rows[0].cells[0].props.shading != Some(red) {
        violations.push(format!(
            "rejectAll: expected original cell shading Some({red:?}), got {:?} (foreign old was Some({blue:?}))",
            t_rej.rows[0].cells[0].props.shading,
        ));
    }

    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let t_acc = accepted.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_acc.rows[0].cells[0].props.shading != Some(red) {
        violations.push(format!("acceptAll: expected revised cell shading Some({red:?}), got {:?}", t_acc.rows[0].cells[0].props.shading,));
    }

    assert!(violations.is_empty(), "cell prior fmt_change probe failed:\n{}", violations.join("\n"));
}

/// Probe (#5571): revised table carrying pre-existing `fmt_change` records at table, row, and
/// cell levels with distinct revision indices (0, 1, 2 in the revised document), while stripped
/// properties match the original. Exercises both misbound indices (0, 1 -> Compare's own
/// Insert/Delete revisions) and an out-of-bounds dangling index (2 -> None).
#[test]
fn compare_revised_multiple_prior_property_changes_do_not_dangle_or_misbind() {
    use wordcraft_doc::props::{Align, CellProps, HeightRule, PropChange, Rgb, RowProps, TableProps};
    let red = Rgb(0xFF, 0, 0);
    let blue = Rgb(0, 0, 0xFF);
    let original = || {
        table_doc(|t| {
            t.props.align = Some(Align::Center);
            t.rows[0].props.height = Some(30.0);
            t.rows[0].props.height_rule = HeightRule::AtLeast;
            t.rows[0].cells[0].props.shading = Some(red);
        })
    };
    let revised = || {
        let mut d = table_doc(|t| {
            t.props.align = Some(Align::Center);
            t.props.fmt_change = PropChange::boxed(0, TableProps { align: Some(Align::Right), ..Default::default() });
            t.rows[0].props.height = Some(30.0);
            t.rows[0].props.height_rule = HeightRule::AtLeast;
            t.rows[0].props.fmt_change = PropChange::boxed(1, RowProps { height: Some(12.0), height_rule: HeightRule::Exact, ..Default::default() });
            t.rows[0].cells[0].props.shading = Some(red);
            t.rows[0].cells[0].props.fmt_change = PropChange::boxed(2, CellProps { shading: Some(blue), ..Default::default() });
        });
        for date in ["2020-01-01T00:00:00Z", "2020-01-02T00:00:00Z", "2020-01-03T00:00:00Z"] {
            d.revisions.push(wordcraft_doc::Revision {
                kind: RevisionKind::Format,
                author: "Prior".into(),
                date: date.into(),
                date_utc: None,
                move_name: None,
            });
        }
        d
    };

    let (s, r) = compare_saved("probe_multi_prior", original(), &revised(), json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 0, "stripped properties match original: compare records no change: {r}");

    let mut violations = Vec::new();
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    for (label, rev_opt) in [
        ("table", t.props.fmt_change.as_ref().map(|c| c.rev)),
        ("row", t.rows[0].props.fmt_change.as_ref().map(|c| c.rev)),
        ("cell", t.rows[0].cells[0].props.fmt_change.as_ref().map(|c| c.rev)),
    ] {
        if let Some(rev_idx) = rev_opt {
            let resolved = s.doc.revisions.get(rev_idx as usize);
            let valid_prior = resolved.is_some_and(|rev| rev.author == "Prior" && rev.kind == RevisionKind::Format);
            if !valid_prior {
                violations.push(format!(
                    "identity ({label}): surviving fmt_change has rev={rev_idx}, resolving in result.revisions (len={}) to {resolved:?} instead of Format by \"Prior\"",
                    s.doc.revisions.len(),
                ));
            }
        }
    }

    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    let t_rej = rejected.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_rej.props.align != Some(Align::Center) {
        violations.push(format!("rejectAll (table): expected align=Some(Center), got {:?}", t_rej.props.align));
    }
    if t_rej.rows[0].props.height != Some(30.0) {
        violations.push(format!("rejectAll (row): expected height=Some(30.0), got {:?}", t_rej.rows[0].props.height));
    }
    if t_rej.rows[0].cells[0].props.shading != Some(red) {
        violations.push(format!("rejectAll (cell): expected shading=Some({red:?}), got {:?}", t_rej.rows[0].cells[0].props.shading,));
    }

    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let t_acc = accepted.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    if t_acc.props.align != Some(Align::Center) || t_acc.rows[0].props.height != Some(30.0) || t_acc.rows[0].cells[0].props.shading != Some(red) {
        violations.push(format!(
            "acceptAll: expected revised props, got table.align={:?}, row.height={:?}, cell.shading={:?}",
            t_acc.props.align, t_acc.rows[0].props.height, t_acc.rows[0].cells[0].props.shading,
        ));
    }

    assert!(violations.is_empty(), "multi-level prior fmt_change probe failed:\n{}", violations.join("\n"));
}

// ============================================================================================
// Regression tests (#5570): foreign revised-side revision metadata on matched paragraphs
// (`Op::Same`), embedded sections, and matched table-cell paragraphs.
// ============================================================================================

/// No tracked formatting record of the source survives on `p`. Pending insertions and deletions
/// (`ins`/`del`) are not formatting records: Compare keeps them.
fn assert_no_para_fmt_records(doc: &Document, p: &Paragraph, label: &str) {
    for (i, r) in p.runs.iter().enumerate() {
        assert!(r.props.fmt_change.is_none(), "{label}: runs[{i}].props.fmt_change leaked: {:?}", r.props.fmt_change);
    }
    assert!(p.mark.fmt_change.is_none(), "{label}: mark.fmt_change leaked: {:?}", p.mark.fmt_change);
    assert!(p.props.fmt_change.is_none(), "{label}: props.fmt_change leaked: {:?}", p.props.fmt_change);
    assert!(p.props.num_change.is_none(), "{label}: props.num_change leaked: {:?}", p.props.num_change);
    if let Some(sect) = p.section.as_deref() {
        assert!(sect.fmt_change.is_none(), "{label}: section.fmt_change leaked: {:?}", sect.fmt_change);
    }
    let _ = doc;
}

/// Matched paragraph (`Op::Same`): foreign revised-side run and paragraph-mark `fmt_change` and
/// paragraph props `fmt_change`/`num_change` are cleared at adoption
/// across both DOCX and native JSON inputs, with zero false changes and clean Accept/Reject All.
#[test]
fn compare_clears_revised_prior_revisions_on_matched_paragraph() {
    use wordcraft_doc::props::{Align, NumChange, ParaProps, PropChange};
    let orig_rev = wordcraft_doc::Revision {
        kind: RevisionKind::Delete,
        author: "OrigAuthor".into(),
        date: "2019-01-01T00:00:00Z".into(),
        date_utc: None,
        move_name: None,
    };
    let prior_rev = |kind: RevisionKind, day: u8| wordcraft_doc::Revision {
        kind,
        author: "RevisedPrior".into(),
        date: format!("2021-06-{day:02}T00:00:00Z"),
        date_utc: None,
        move_name: None,
    };
    let make_orig = || {
        let mut p = Paragraph::with_text("Same text", CharProps { bold: Some(true), ..Default::default() });
        p.mark.italic = Some(true);
        p.props.align = Some(Align::Center);
        let mut d = Document::from_text("x");
        d.body = vec![para_block(p)];
        d.revisions = vec![orig_rev.clone()];
        d
    };
    let make_rev = || {
        let mut p = Paragraph::with_text("Same text", CharProps { bold: Some(true), ..Default::default() });
        p.runs[0].props.fmt_change = PropChange::boxed(0, CharProps { bold: Some(false), ..Default::default() });
        p.mark.italic = Some(true);
        p.mark.fmt_change = PropChange::boxed(2, CharProps { italic: Some(false), ..Default::default() });
        p.props.align = Some(Align::Center);
        p.props.fmt_change = PropChange::boxed(3, ParaProps { align: Some(Align::Right), ..Default::default() });
        let mut d = Document::from_text("x");
        d.body = vec![para_block(p)];
        d.revisions = vec![
            prior_rev(RevisionKind::Format, 1),
            prior_rev(RevisionKind::Insert, 2),
            prior_rev(RevisionKind::Format, 3),
            prior_rev(RevisionKind::Format, 4),
        ];
        d
    };

    // 1. DOCX round-trip (combined misbind + dangling indices).
    let (s_docx, r_docx) = compare_saved("para_clear_docx", make_orig(), &make_rev(), json!({"author": "Comparer"}));
    assert_eq!(r_docx["changes"], 0, "matching live props with foreign para revisions is zero changes: {r_docx}");
    assert_no_para_fmt_records(&s_docx.doc, s_docx.doc.body[0].as_para().unwrap(), "docx");

    // 2. Native JSON with `props.num_change` at dangling index 5.
    let mut rev_json = make_rev();
    if let Block::Para(p) = Arc::make_mut(&mut rev_json.body[0]) {
        p.props.num_change = Some(Box::new(NumChange { rev: 5, original: "1.".into() }));
    }
    rev_json.revisions.push(prior_rev(RevisionKind::Delete, 5));
    rev_json.revisions.push(prior_rev(RevisionKind::Format, 6));
    let (s_json, r_json) = compare_saved_json("para_clear_json", make_orig(), &rev_json, json!({"author": "Comparer"}));
    assert_eq!(r_json["changes"], 0, "matching live props (json) is zero changes: {r_json}");
    assert_no_para_fmt_records(&s_json.doc, s_json.doc.body[0].as_para().unwrap(), "json");

    let mut rej = Session::new(s_json.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let p_rej = rej.doc.body[0].as_para().unwrap();
    assert_eq!(p_rej.plain_text(), "Same text");
    assert_eq!(p_rej.runs[0].props.bold, Some(true));
    assert_eq!(p_rej.mark.italic, Some(true));
    assert_eq!(p_rej.props.align, Some(Align::Center));

    let mut acc = Session::new(s_json.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let p_acc = acc.doc.body[0].as_para().unwrap();
    assert_eq!(p_acc.plain_text(), "Same text");
    assert_eq!(p_acc.runs[0].props.bold, Some(true));
    assert_eq!(p_acc.mark.italic, Some(true));
    assert_eq!(p_acc.props.align, Some(Align::Center));
}

/// Endpoint equivalence (#5570 item 3): a revised cell carrying a foreign `merge_change` (e.g. a
/// pending split at revision 0) on the `diff_table` media-difference path must have its foreign
/// `merge_change` cleared and must not trigger a spurious `fmt_change` or bind to Compare's Insert
/// revision.
#[test]
fn compare_diff_table_clears_foreign_cell_merge_change() {
    use wordcraft_doc::props::{CellMergeChange, CellPicture, MergeMark};
    use wordcraft_doc::table::{Cell, Row, Table};

    let make_doc = |pic: &[u8], with_split: bool| -> Document {
        let mut d = Document::from_text("x");
        let media = d.add_media(pic.to_vec(), "png");
        let mut c0 = Cell::with_text("Pic");
        c0.props.picture = Some(Box::new(CellPicture { media, size: [10.0, 10.0], ..Default::default() }));
        let mut c1 = Cell::with_text("Other");
        if with_split {
            c1.props.merge_change = Some(CellMergeChange { rev: 0, v_merge: None, v_merge_orig: Some(MergeMark::Restart) });
            d.revisions.push(wordcraft_doc::Revision {
                kind: RevisionKind::Format,
                author: "RevisedPrior".into(),
                date: "2020-01-01T00:00:00Z".into(),
                date_utc: None,
                move_name: None,
            });
        }
        let t = Table { grid: vec![100.0, 100.0], rows: vec![Row { cells: vec![c0, c1], ..Default::default() }], ..Default::default() };
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d
    };

    let orig = make_doc(b"pic-orig", false);
    let rev = make_doc(b"pic-rev", true);
    let mut direct_rej = Session::new(orig.clone());
    direct_rej.run("review.rejectAll", &json!({})).unwrap();
    let mut direct_acc = Session::new(rev.clone());
    direct_acc.run("review.acceptAll", &json!({})).unwrap();

    let (s, r) = compare_saved_json("diff_table_merge_change", orig, &rev, json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 1, "only the cell picture change counts, not foreign merge_change: {r}");
    let t = s.doc.body[0].as_table().unwrap();
    assert!(t.rows[0].cells[1].props.merge_change.is_none(), "foreign merge_change cleared in diff_table");
    assert!(t.rows[0].cells[1].props.fmt_change.is_none(), "no spurious fmt_change recorded for foreign merge_change");

    let mut cmp_acc = Session::new(s.doc.clone());
    cmp_acc.run("review.acceptAll", &json!({})).unwrap();
    let pic_bytes = |d: &Document| {
        let key = &d.body[0].as_table().unwrap().rows[0].cells[0].props.picture.as_ref().unwrap().media;
        d.media.get(key).map(|b| (**b).clone())
    };
    assert_eq!(pic_bytes(&cmp_acc.doc), pic_bytes(&direct_acc.doc));
    assert!(cmp_acc.doc.revisions.is_empty());
    assert!(cmp_acc.doc.body[0].as_table().unwrap().rows[0].cells[1].props.merge_change.is_none());

    let mut cmp_rej = Session::new(s.doc.clone());
    cmp_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(pic_bytes(&cmp_rej.doc), pic_bytes(&direct_rej.doc));
    assert!(cmp_rej.doc.revisions.is_empty());
    assert!(cmp_rej.doc.body[0].as_table().unwrap().rows[0].cells[1].props.merge_change.is_none());
}

/// Regression (#5570 item 5): structural row grid offsets (`grid_before`/`w_before`/`grid_after`/
/// `w_after`) must also be excluded from row snapshots on the `diff_table` media-difference path.
#[test]
fn compare_diff_table_excludes_row_grid_offsets_from_row_revisions() {
    use wordcraft_doc::props::{CellPicture, RowProps};
    use wordcraft_doc::table::{Cell, Row, Table};

    let make_doc = |pic: &[u8], w_before: Option<f32>, cant_split: bool| -> Document {
        let mut d = Document::from_text("x");
        let media = d.add_media(pic.to_vec(), "png");
        let mut c0 = Cell::with_text("Pic");
        c0.props.picture = Some(Box::new(CellPicture { media, size: [10.0, 10.0], ..Default::default() }));
        let t = Table {
            grid: vec![100.0, 100.0],
            rows: vec![Row { props: RowProps { grid_before: 1, w_before, cant_split, ..Default::default() }, cells: vec![c0], ..Default::default() }],
            ..Default::default()
        };
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d
    };

    // 1. Only w_before (100 -> 80) + cell picture change: only 1 change (cell picture), no row fmt_change.
    let (s1, r1) = compare_saved_json(
        "diff_table_w_before_only",
        make_doc(b"orig", Some(100.0), false),
        &make_doc(b"rev", Some(80.0), false),
        json!({"author": "Comparer"}),
    );
    assert_eq!(r1["changes"], 1, "w_before change must not emit a spurious row revision: {r1}");
    let row1 = &s1.doc.body[0].as_table().unwrap().rows[0];
    assert!(row1.props.fmt_change.is_none(), "no w:trPrChange recorded for w_before on diff_table path");
    assert_eq!(row1.props.grid_before, 1, "live grid_before preserved");
    assert_eq!(row1.props.w_before, Some(80.0), "live w_before preserved");

    // 2. Real row formatting change (`cant_split`) alongside w_before (100 -> 80) + cell picture:
    //    row snapshot anchors to the revised row's live structural offsets, so row_diff hides
    //    structural widths and Reject keeps live offsets.
    let (mut s2, r2) = compare_saved_json(
        "diff_table_w_before_fmt",
        make_doc(b"orig", Some(100.0), false),
        &make_doc(b"rev", Some(80.0), true),
        json!({"author": "Comparer"}),
    );
    assert_eq!(r2["changes"], 2, "cell picture + cant_split = 2 changes: {r2}");
    let row2 = &s2.doc.body[0].as_table().unwrap().rows[0];
    let ch = row2.props.fmt_change.as_ref().expect("cant_split recorded w:trPrChange");
    assert_eq!(ch.old.grid_before, 1, "snapshot anchors live grid_before");
    assert_eq!(ch.old.w_before, Some(80.0), "snapshot anchors live w_before (not orig 100.0)");
    let diff = crate::cmd::fmt_revisions::row_diff(&row2.props);
    assert!(diff.iter().any(|d| d["prop"] == "cantSplit"));
    assert!(diff.iter().all(|d| !matches!(d["prop"].as_str(), Some("gridBefore" | "wBefore" | "gridAfter" | "wAfter"))));

    s2.run("review.rejectAll", &json!({})).unwrap();
    let rej_row = &s2.doc.body[0].as_table().unwrap().rows[0];
    assert!(!rej_row.props.cant_split);
    assert_eq!(rej_row.props.grid_before, 1);
    assert_eq!(rej_row.props.w_before, Some(80.0));
}
/// A pre-existing revised-side `run.ins = Some(0)` is the revised document's own pending
/// insertion: it is kept, and it must not be mistaken for Compare's own `Insert` revision at
/// index 0 (`own_insert` check in `Recorder::para`) and suppress recording a real formatting
/// difference on the same run.
#[test]
fn compare_matched_paragraph_run_ins_does_not_suppress_real_fmt_diff() {
    let orig = {
        let mut d = Document::from_text("x");
        d.body = vec![para_block(Paragraph::with_text("Same text", CharProps::default()))];
        d
    };
    let rev = {
        let mut p = Paragraph::with_text("Same text", CharProps { bold: Some(true), ins: Some(0), ..Default::default() });
        p.runs[0].props.ins = Some(0);
        let mut d = Document::from_text("x");
        d.body = vec![para_block(p)];
        d.revisions = vec![wordcraft_doc::Revision {
            kind: RevisionKind::Insert,
            author: "RevisedPrior".into(),
            date: "2021-06-01T00:00:00Z".into(),
            date_utc: None,
            move_name: None,
        }];
        d
    };

    let (s, r) = compare_saved("para_ins_no_suppress", orig, &rev, json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 1, "bold diff must be recorded: {r}");
    let p = s.doc.body[0].as_para().unwrap();
    assert!(p.runs[0].props.ins.is_some(), "the revised document's pending insertion is kept");
    let ch = p.runs[0].props.fmt_change.as_ref().expect("real bold diff must not be suppressed");
    let rev_rec = s.doc.revisions.get(ch.rev as usize).expect("rev in range");
    assert_eq!(rev_rec.kind, RevisionKind::Format);
    assert_eq!(rev_rec.author, "Comparer");
}

/// Foreign revised-side paragraph revisions are cleared even when `compare_formatting` is skipped
/// (`formatting: false` or `caseChanges: false` with differing case), and replaced cleanly with
/// Compare's own Format revision when `formatting: true` with real formatting differences.
#[test]
fn compare_clears_revised_prior_revisions_when_formatting_off_or_case_folded() {
    use wordcraft_doc::props::{Align, ParaProps, PropChange};
    let make_orig = || {
        let mut p = Paragraph::with_text("Same text", CharProps::default());
        p.props.align = Some(Align::Left);
        let mut d = Document::from_text("x");
        d.body = vec![para_block(p)];
        d
    };
    let make_rev = |text: &str| {
        let mut p = Paragraph::with_text(text, CharProps { bold: Some(true), ..Default::default() });
        p.runs[0].props.fmt_change = PropChange::boxed(0, CharProps { italic: Some(true), ..Default::default() });
        p.mark.italic = Some(true);
        p.mark.fmt_change = PropChange::boxed(1, CharProps { bold: Some(true), ..Default::default() });
        p.props.align = Some(Align::Center);
        p.props.fmt_change = PropChange::boxed(2, ParaProps { align: Some(Align::Right), ..Default::default() });
        let mut d = Document::from_text("x");
        d.body = vec![para_block(p)];
        for day in 1..=3u8 {
            d.revisions.push(wordcraft_doc::Revision {
                kind: RevisionKind::Format,
                author: "RevisedPrior".into(),
                date: format!("2021-06-{day:02}T00:00:00Z"),
                date_utc: None,
                move_name: None,
            });
        }
        d
    };

    // 1. formatting: false -> all foreign revisions cleared, zero changes.
    let (s_off, r_off) = compare_saved_json("para_fmt_off", make_orig(), &make_rev("Same text"), json!({"author": "Comparer", "formatting": false}));
    assert_eq!(r_off["changes"], 0);
    assert_no_para_fmt_records(&s_off.doc, s_off.doc.body[0].as_para().unwrap(), "formatting=false");

    // 2. caseChanges: false with differing case -> compare_formatting skipped, foreign revisions cleared.
    let (s_cf, r_cf) = compare_saved_json(
        "para_casefold",
        make_orig(),
        &make_rev("same text"),
        json!({"author": "Comparer", "caseChanges": false, "formatting": true}),
    );
    assert_eq!(r_cf["changes"], 0);
    assert_no_para_fmt_records(&s_cf.doc, s_cf.doc.body[0].as_para().unwrap(), "caseChanges=false");

    // 3. formatting: true -> real formatting differences recorded under Comparer, clean Accept/Reject.
    let (s_on, r_on) = compare_saved_json("para_fmt_on", make_orig(), &make_rev("Same text"), json!({"author": "Comparer", "formatting": true}));
    assert_eq!(r_on["changes"], 1);
    let p_on = s_on.doc.body[0].as_para().unwrap();
    for rev_idx in [
        p_on.runs[0].props.fmt_change.as_ref().map(|c| c.rev),
        p_on.mark.fmt_change.as_ref().map(|c| c.rev),
        p_on.props.fmt_change.as_ref().map(|c| c.rev),
    ] {
        let rev = s_on.doc.revisions.get(rev_idx.expect("Compare recorded fmt_change") as usize).unwrap();
        assert_eq!(rev.kind, RevisionKind::Format);
        assert_eq!(rev.author, "Comparer");
    }
    let mut rej = Session::new(s_on.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let p_rej = rej.doc.body[0].as_para().unwrap();
    assert!(p_rej.runs[0].props.bold.is_none());
    assert!(p_rej.mark.italic.is_none());
    assert_eq!(p_rej.props.align, Some(Align::Left));
}

/// Foreign `section.fmt_change` on a matched paragraph's embedded section is cleared whether both
/// sides carry a section or only the revised side does, and matching `last_section` with prior
/// `fmt_change` on either side does not emit a spurious change.
#[test]
fn compare_clears_revised_prior_section_fmt_change_on_matched_paragraph() {
    use wordcraft_doc::props::PropChange;
    use wordcraft_doc::section::SectionProps;
    let prior_rev = |day: u8| wordcraft_doc::Revision {
        kind: RevisionKind::Format,
        author: "RevisedPrior".into(),
        date: format!("2021-06-{day:02}T00:00:00Z"),
        date_utc: None,
        move_name: None,
    };

    // 1. Both sides carry an embedded section with matching live landscape=true.
    let orig_both = {
        let mut p0 = Paragraph::with_text("Section para", CharProps::default());
        p0.section = Some(Box::new(SectionProps { landscape: true, ..Default::default() }));
        let mut d = Document::from_text("x");
        d.body = vec![para_block(p0), para_block(Paragraph::with_text("Trailing", CharProps::default()))];
        d
    };
    let rev_both = {
        let mut p0 = Paragraph::with_text("Section para", CharProps::default());
        p0.section = Some(Box::new(SectionProps {
            landscape: true,
            fmt_change: PropChange::boxed(5, SectionProps { landscape: false, ..Default::default() }),
            ..Default::default()
        }));
        let mut d = Document::from_text("x");
        d.body = vec![para_block(p0), para_block(Paragraph::with_text("Trailing", CharProps::default()))];
        d.revisions = (1..=6).map(prior_rev).collect();
        d
    };
    let (s1, r1) = compare_saved_json("sect_both_clear", orig_both, &rev_both, json!({"author": "Comparer"}));
    assert_eq!(r1["changes"], 0);
    assert_no_para_fmt_records(&s1.doc, s1.doc.body[0].as_para().unwrap(), "sect_both");

    // 2. Only revised paragraph carries an embedded section with foreign fmt_change.
    let orig_none = {
        let mut d = Document::from_text("x");
        d.body = vec![
            para_block(Paragraph::with_text("Section para", CharProps::default())),
            para_block(Paragraph::with_text("Trailing", CharProps::default())),
        ];
        d
    };
    let (s2, r2) = compare_saved_json("sect_rev_only_clear", orig_none, &rev_both, json!({"author": "Comparer"}));
    assert_eq!(r2["changes"], 0);
    assert_no_para_fmt_records(&s2.doc, s2.doc.body[0].as_para().unwrap(), "sect_rev_only");

    // 3. Final section: original has a pending fmt_change while revised matches live landscape=true.
    let mut orig_last = Document::from_text("Same");
    orig_last.last_section.landscape = true;
    orig_last.last_section.fmt_change = PropChange::boxed(0, SectionProps { landscape: false, ..Default::default() });
    orig_last.revisions.push(prior_rev(1));
    let mut rev_last = Document::from_text("Same");
    rev_last.last_section.landscape = true;
    let (_, r3) = compare_saved_json("last_sect_orig_prior", orig_last, &rev_last, json!({"author": "Comparer"}));
    assert_eq!(r3["changes"], 0, "matching final section with original prior fmt_change is zero changes: {r3}");
}

/// Foreign revised-side paragraph revisions inside table cells are cleared on both the matched-table
/// (`compare_block`) path and the cell-diff (`diff_table`) path.
#[test]
fn compare_clears_revised_prior_para_revisions_inside_table_cells() {
    use wordcraft_doc::props::{Align, CellPicture, CellProps, ParaProps, PropChange, Rgb};
    use wordcraft_doc::table::{Cell, Row, Table};
    let prior_rev = |kind: RevisionKind, day: u8| wordcraft_doc::Revision {
        kind,
        author: "RevisedPrior".into(),
        date: format!("2021-06-{day:02}T00:00:00Z"),
        date_utc: None,
        move_name: None,
    };

    // 1. Matched table (`compare_block` path): cell[0][0] paragraph carries foreign revisions.
    let orig_t = table_doc(|t| {
        let mut p = Paragraph::with_text("A", CharProps { bold: Some(true), ..Default::default() });
        p.mark.italic = Some(true);
        p.props.align = Some(Align::Center);
        t.rows[0].cells[0].blocks = vec![para_block(p)];
    });
    let mut rev_t = table_doc(|t| {
        let mut p = Paragraph::with_text("A", CharProps { bold: Some(true), ..Default::default() });
        p.runs[0].props.fmt_change = PropChange::boxed(0, CharProps { bold: Some(false), ..Default::default() });
        p.runs[0].props.ins = Some(1);
        p.mark.italic = Some(true);
        p.mark.fmt_change = PropChange::boxed(2, CharProps { italic: Some(false), ..Default::default() });
        p.props.align = Some(Align::Center);
        p.props.fmt_change = PropChange::boxed(3, ParaProps { align: Some(Align::Right), ..Default::default() });
        t.rows[0].cells[0].blocks = vec![para_block(p)];
        t.rows[0].cells[0].props.fmt_change = PropChange::boxed(0, CellProps { shading: Some(Rgb(0, 0, 255)), ..Default::default() });
    });
    rev_t.revisions = vec![
        prior_rev(RevisionKind::Format, 1),
        prior_rev(RevisionKind::Insert, 2),
        prior_rev(RevisionKind::Format, 3),
        prior_rev(RevisionKind::Format, 4),
    ];
    let (s1, r1) = compare_saved("cell_para_matched", orig_t, &rev_t, json!({"author": "Comparer"}));
    assert_eq!(r1["changes"], 0, "matched table cell with foreign para revisions is zero changes: {r1}");
    let t1 = s1.doc.body[0].as_table().unwrap();
    assert!(t1.rows[0].cells[0].props.fmt_change.is_none());
    assert_no_para_fmt_records(&s1.doc, t1.rows[0].cells[0].blocks[0].as_para().unwrap(), "matched_table_cell");

    // 2. Cell-diff table (`diff_table` path triggered by differing media in cell[0][0]).
    let make_diff_doc = |pic: &[u8], with_foreign: bool| -> Document {
        let mut d = Document::from_text("x");
        let media = d.add_media(pic.to_vec(), "png");
        let mut c0 = Cell::with_text("Pic");
        c0.props.picture = Some(Box::new(CellPicture { media, size: [10.0, 10.0], ..Default::default() }));
        let mut p = Paragraph::with_text("Cell matched para", CharProps { bold: Some(true), ..Default::default() });
        p.mark.italic = Some(true);
        p.props.align = Some(Align::Center);
        if with_foreign {
            p.runs[0].props.fmt_change = PropChange::boxed(0, CharProps { bold: Some(false), ..Default::default() });
            p.runs[0].props.ins = Some(1);
            p.mark.fmt_change = PropChange::boxed(2, CharProps { italic: Some(false), ..Default::default() });
            p.props.fmt_change = PropChange::boxed(3, ParaProps { align: Some(Align::Right), ..Default::default() });
            d.revisions = vec![
                prior_rev(RevisionKind::Format, 1),
                prior_rev(RevisionKind::Insert, 2),
                prior_rev(RevisionKind::Format, 3),
                prior_rev(RevisionKind::Format, 4),
            ];
        }
        let c1 = Cell { props: CellProps { span: 1, ..Default::default() }, blocks: vec![para_block(p)], ..Default::default() };
        let t = Table { grid: vec![100.0, 100.0], rows: vec![Row { cells: vec![c0, c1], ..Default::default() }], ..Default::default() };
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d
    };
    let (s2, _) =
        compare_saved_json("cell_para_diff_table", make_diff_doc(b"orig", false), &make_diff_doc(b"rev", true), json!({"author": "Comparer"}));
    let t2 = s2.doc.body[0].as_table().unwrap();
    assert!(t2.rows[0].cells[0].props.fmt_change.is_some());
    assert_no_para_fmt_records(&s2.doc, t2.rows[0].cells[1].blocks[0].as_para().unwrap(), "diff_table_cell");
}

/// Structural row grid offsets (`grid_before`/`w_before`/`grid_after`/`w_after`) must not be
/// captured in `w:trPrChange` or restored independently of cell spans on Reject.
#[test]
fn compare_does_not_record_row_grid_offsets_independently_of_cell_spans() {
    use wordcraft_doc::props::{CellProps, RowProps};
    use wordcraft_doc::table::{Cell, Row, Table};
    let make_doc = |grid_before: u32, w_before: Option<f32>, span0: u32, cant_split: bool| -> Document {
        let mut d = Document::from_text("x");
        let t = Table {
            grid: vec![100.0, 100.0, 100.0],
            rows: vec![Row {
                props: RowProps { grid_before, w_before, cant_split, ..Default::default() },
                cells: vec![
                    Cell {
                        props: CellProps { span: span0, ..Default::default() },
                        blocks: vec![para_block(Paragraph::with_text("A", CharProps::default()))],
                        ..Default::default()
                    },
                    Cell {
                        props: CellProps { span: 1, ..Default::default() },
                        blocks: vec![para_block(Paragraph::with_text("B", CharProps::default()))],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d
    };

    // 1. Only grid_before + span0 differ (both rows occupy 3 grid columns): zero formatting changes.
    let orig = make_doc(1, Some(100.0), 1, false);
    let rev = make_doc(0, None, 2, false);
    let (s, r) = compare_saved_json("row_grid_offsets_only", orig, &rev, json!({"author": "Comparer"}));
    assert_eq!(r["changes"], 0, "structural grid_before/span shift is not a formatting change: {r}");
    let t = s.doc.body[0].as_table().unwrap();
    assert!(t.rows[0].props.fmt_change.is_none(), "no w:trPrChange recorded for grid_before alone");

    // 2. When a real row formatting property (`cant_split`) also changes, Reject restores
    //    `cant_split` while preserving live grid offsets so column count stays 3 (not 4),
    //    and `row_diff` does not report `gridBefore` or `wBefore`.
    let orig2 = make_doc(1, Some(100.0), 1, false);
    let rev2 = make_doc(0, None, 2, true);
    let (mut s2, r2) = compare_saved_json("row_grid_offsets_with_fmt", orig2, &rev2, json!({"author": "Comparer"}));
    assert_eq!(r2["changes"], 1);
    let t2 = s2.doc.body[0].as_table().unwrap();
    let props_diff = crate::cmd::fmt_revisions::row_diff(&t2.rows[0].props);
    assert!(
        props_diff.iter().all(|d| !matches!(d["prop"].as_str(), Some("gridBefore" | "wBefore" | "gridAfter" | "wAfter"))),
        "row_diff must not list structural grid offsets: {props_diff:?}"
    );
    s2.run("review.rejectAll", &json!({})).unwrap();
    let r_rej = &s2.doc.body[0].as_table().unwrap().rows[0];
    assert!(!r_rej.props.cant_split, "rejectAll restores cant_split");
    assert_eq!(r_rej.props.grid_before, 0, "rejectAll keeps live grid_before aligned with live spans");
    assert_eq!(r_rej.props.w_before, None, "rejectAll keeps live w_before aligned with live spans");
    assert_eq!(r_rej.props.grid_before as usize + r_rej.cells.iter().map(|c| c.span()).sum::<usize>(), 3, "row still spans 3 grid columns");

    // 3. Reverse direction (orig has no leading offset, rev adds grid_before=1 + w_before=100
    //    with span0=1 alongside cant_split): snapshot anchors live offsets (1, Some(100.0)), so
    //    row_diff hides them and Reject keeps the live shifted layout aligned with span0=1.
    let orig3 = make_doc(0, None, 2, false);
    let rev3 = make_doc(1, Some(100.0), 1, true);
    let (mut s3, r3) = compare_saved_json("row_grid_offsets_with_fmt_added", orig3, &rev3, json!({"author": "Comparer"}));
    assert_eq!(r3["changes"], 1);
    let t3 = s3.doc.body[0].as_table().unwrap();
    let ch3 = t3.rows[0].props.fmt_change.as_ref().expect("cant_split recorded");
    assert_eq!((ch3.old.grid_before, ch3.old.w_before), (1, Some(100.0)), "snapshot anchors live offsets");
    let diff3 = crate::cmd::fmt_revisions::row_diff(&t3.rows[0].props);
    assert!(diff3.iter().all(|d| !matches!(d["prop"].as_str(), Some("gridBefore" | "wBefore" | "gridAfter" | "wAfter"))));
    s3.run("review.rejectAll", &json!({})).unwrap();
    let r3_rej = &s3.doc.body[0].as_table().unwrap().rows[0];
    assert!(!r3_rej.props.cant_split, "rejectAll restores cant_split");
    assert_eq!((r3_rej.props.grid_before, r3_rej.props.w_before), (1, Some(100.0)), "rejectAll keeps live shifted layout");
    assert_eq!(r3_rej.props.grid_before as usize + r3_rej.cells.iter().map(|c| c.span()).sum::<usize>(), 3);
}

/// Ordinary tracked edits (`fmt_revisions::record`) must not strip pre-existing `w:tblPrExChange`
/// (`row.props.exceptions.fmt_change`) from the row snapshot, so rejecting a tracked `cant_split`
/// edit restores `cant_split` without dropping the unrelated row-exception formatting record.
#[test]
fn compare_tracked_row_edit_preserves_unrelated_row_exception_fmt_change_on_reject() {
    use wordcraft_doc::props::{PropChange, Rgb, TableProps};
    let green = Rgb(0, 0x80, 0);
    let blue = Rgb(0, 0, 0xFF);

    let mut d = table_doc(|t| {
        t.rows[0].props.exceptions = Some(Box::new(TableProps {
            shading: Some(green),
            fmt_change: PropChange::boxed(0, TableProps { shading: Some(blue), ..Default::default() }),
            ..Default::default()
        }));
    });
    d.revisions.push(wordcraft_doc::Revision {
        kind: RevisionKind::Format,
        author: "Earlier".into(),
        date: "2020-01-01T00:00:00Z".into(),
        date_utc: None,
        move_name: None,
    });
    d.settings.track_changes = true;

    let mut s = Session::new(d);
    s.prefs.markup.track_formatting = true;
    s.author = "Editor".into();
    let before = s.doc.clone();
    if let Block::Table(t) = Arc::make_mut(&mut s.doc.body[0]) {
        t.rows[0].props.cant_split = true;
    }
    crate::cmd::fmt_revisions::record(&mut s, "table.rowProps", &before);

    // Reject only the row's cant_split formatting change (`resolve_row`).
    if let Block::Table(t) = Arc::make_mut(&mut s.doc.body[0]) {
        assert!(t.rows[0].props.fmt_change.is_some(), "cant_split edit recorded w:trPrChange");
        crate::cmd::fmt_revisions::resolve_row(&mut t.rows[0], false);
        assert!(!t.rows[0].props.cant_split, "reject restored cant_split=false");
        let ex = t.rows[0].props.exceptions.as_deref().expect("row exceptions kept");
        let ex_ch = ex.fmt_change.as_ref().expect("unrelated row-exception fmt_change survived row reject");
        assert_eq!(ex_ch.rev, 0);
        assert_eq!(ex_ch.old.shading, Some(blue));
    } else {
        panic!("expected table");
    }
}

/// `compare_block` must pass the matched table's actual nesting depth to `Recorder::block` so it
/// shares the exact `MAX_DEPTH` (16) boundary with `resolve_containers`: a nested table at document
/// depth 17 (`> MAX_DEPTH`) inside a `diff_table` cell must not receive a `fmt_change` record that
/// Accept All / Reject All cannot reach.
#[test]
fn compare_block_honours_table_nesting_depth_boundary() {
    use wordcraft_doc::props::{CellPicture, CellProps, Rgb};
    use wordcraft_doc::table::{Cell, Row, Table};
    let green = Rgb(0, 0x80, 0);
    let red = Rgb(0xFF, 0, 0);

    // Build an outer table (depth 0) with a cell picture difference in cell[0][0] (entering
    // `diff_table` -> `diff_blocks(..., depth=1)`) and a matched nested chain in cell[0][1]
    // reaching document depth `MAX_DEPTH + 1` (17), with a shading change at depth 17.
    let inner_nesting = crate::cmd::fmt_revisions::MAX_DEPTH; // outer(0) -> matched(1) -> ... -> leaf(17)
    let make_doc = |pic: &[u8], leaf_shading: Rgb| -> Document {
        let mut cur = Table {
            grid: vec![40.0],
            rows: vec![Row {
                cells: vec![Cell {
                    props: CellProps { span: 1, shading: Some(leaf_shading), ..Default::default() },
                    blocks: vec![para_block(Paragraph::with_text("deep", CharProps::default()))],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        for _ in 0..inner_nesting {
            cur = Table {
                grid: vec![60.0],
                rows: vec![Row {
                    cells: vec![Cell {
                        props: CellProps { span: 1, ..Default::default() },
                        blocks: vec![Arc::new(Block::Table(cur)), para_block(Paragraph::new())],
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };
        }
        let mut d = Document::from_text("x");
        let media = d.add_media(pic.to_vec(), "png");
        let mut c0 = Cell::with_text("Pic");
        c0.props.picture = Some(Box::new(CellPicture { media, size: [10.0, 10.0], ..Default::default() }));
        let c1 = Cell {
            props: CellProps { span: 1, ..Default::default() },
            blocks: vec![Arc::new(Block::Table(cur)), para_block(Paragraph::new())],
            ..Default::default()
        };
        let outer = Table { grid: vec![100.0, 100.0], rows: vec![Row { cells: vec![c0, c1], ..Default::default() }], ..Default::default() };
        d.body = vec![Arc::new(Block::Table(outer)), para_block(Paragraph::new())];
        d
    };

    let (mut s, _) = compare_saved_json("depth_boundary", make_doc(b"orig", green), &make_doc(b"rev", red), json!({"author": "Comparer"}));
    let mut cur = s.doc.body[0].as_table().unwrap().rows[0].cells[1].blocks[0].as_table().unwrap();
    for _ in 0..inner_nesting {
        cur = cur.rows[0].cells[0].blocks[0].as_table().unwrap();
    }
    assert!(
        cur.rows[0].cells[0].props.fmt_change.is_none(),
        "table at document depth {} (> MAX_DEPTH={}) must not receive an unresolvable fmt_change",
        inner_nesting + 1,
        crate::cmd::fmt_revisions::MAX_DEPTH
    );

    // Accept All clears revisions cleanly without leaving any dangling revision index.
    s.run("review.acceptAll", &json!({})).unwrap();
    assert!(s.doc.revisions.is_empty());
    let mut cur_acc = s.doc.body[0].as_table().unwrap().rows[0].cells[1].blocks[0].as_table().unwrap();
    for _ in 0..inner_nesting {
        cur_acc = cur_acc.rows[0].cells[0].blocks[0].as_table().unwrap();
    }
    assert!(cur_acc.rows[0].cells[0].props.fmt_change.is_none());
}

/// A one-cell table holding "A" (center it, keep its row together and shade its cell red when
/// `changed`), inside `wrappers` one-cell tables that each end their cell with a paragraph.
fn nested_leaf_table(wrappers: usize, changed: bool) -> wordcraft_doc::table::Table {
    use wordcraft_doc::props::{Align, Rgb};
    use wordcraft_doc::table::{Cell, Row, Table};
    let mut leaf = Table { grid: vec![40.0], rows: vec![Row { cells: vec![Cell::with_text("A")], ..Default::default() }], ..Default::default() };
    if changed {
        leaf.props.align = Some(Align::Center);
        leaf.rows[0].props.cant_split = true;
        leaf.rows[0].cells[0].props.shading = Some(Rgb(0xFF, 0, 0));
    }
    (0..wrappers).fold(leaf, |inner, _| Table {
        grid: vec![60.0],
        rows: vec![Row {
            cells: vec![Cell { blocks: vec![Arc::new(Block::Table(inner)), para_block(Paragraph::new())], ..Cell::with_text("") }],
            ..Default::default()
        }],
        ..Default::default()
    })
}

/// The leaf table of [`nested_leaf_table`] in `d`'s body.
fn nested_leaf(d: &Document, wrappers: usize) -> &wordcraft_doc::table::Table {
    let mut t = d.body[0].as_table().unwrap();
    for _ in 0..wrappers {
        t = t.rows[0].cells[0].blocks[0].as_table().unwrap();
    }
    t
}

/// The Reviewing Pane lists the table, row and cell changes Compare records in a paired footnote
/// or endnote, at the note's table, and Accept All and Reject All resolve them.
#[test]
fn compare_lists_table_changes_in_footnotes_and_endnotes() {
    use wordcraft_doc::props::Align;
    for endnote in [false, true] {
        let kind = if endnote { wordcraft_doc::PartKind::Endnote } else { wordcraft_doc::PartKind::Footnote };
        let note_id = |d: &Document| d.parts.iter().find(|(_, p)| p.kind == kind).map(|(k, _)| *k).unwrap();
        // The note with a one-cell table holding "A" before its paragraph.
        let doc = |changed: bool| {
            let mut s = session_with_note("Body paragraph.", "note text", endnote);
            let id = note_id(&s.doc);
            s.doc.parts.get_mut(&id).unwrap().blocks.insert(0, Arc::new(Block::Table(nested_leaf_table(0, changed))));
            s.doc
        };
        let note_table = |d: &Document| d.parts[&note_id(d)].blocks[0].as_table().unwrap().clone();
        for accept in [false, true] {
            let tag = format!("note-list-{endnote}-{accept}");
            let (mut s, r) = compare_saved_json(&tag, doc(false), &doc(true), json!({"author": "Comparer"}));
            assert!(note_table(&s.doc).props.fmt_change.is_some(), "endnote {endnote}: the note table's change is recorded: {r}");
            let list = s.run("review.changes", &json!({})).unwrap();
            let list = list.as_array().unwrap();
            let at = crate::cmd::pos_json(&Pos { story: StoryRef::Part(note_id(&s.doc)), path: wordcraft_doc::Path(vec![0, 0, 0, 0]), off: 0 });
            assert_eq!(list.len(), 3, "endnote {endnote}: the table, row and cell changes list: {list:?}");
            assert!(list.iter().all(|c| c["kind"] == "format" && c["start"] == at), "endnote {endnote}: at the note's table: {list:?}");

            s.run(if accept { "review.acceptAll" } else { "review.rejectAll" }, &json!({})).unwrap();
            let t = note_table(&s.doc);
            assert!(t.props.fmt_change.is_none() && t.rows[0].props.fmt_change.is_none() && t.rows[0].cells[0].props.fmt_change.is_none());
            assert_eq!(t.props.align == Some(Align::Center), accept, "endnote {endnote}, accept {accept}: alignment");
            assert_eq!(t.rows[0].props.cant_split, accept, "endnote {endnote}, accept {accept}: cantSplit");
            assert_eq!(t.rows[0].cells[0].props.shading.is_some(), accept, "endnote {endnote}, accept {accept}: shading");
            assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
        }
    }
}

/// The Reviewing Pane lists the paragraph and character formatting changes Compare records in a
/// paired footnote's or endnote's table, with its text and the table unchanged, over the changed
/// text in the cell; Accept All keeps the new formatting and Reject All restores the old.
#[test]
fn compare_lists_cell_formatting_in_footnotes_and_endnotes() {
    use wordcraft_doc::props::Align;
    use wordcraft_doc::table::Cell;
    for endnote in [false, true] {
        let kind = if endnote { wordcraft_doc::PartKind::Endnote } else { wordcraft_doc::PartKind::Footnote };
        let note_id = |d: &Document| d.parts.iter().find(|(_, p)| p.kind == kind).map(|(k, _)| *k).unwrap();
        for bold in [false, true] {
            // The note with a one-cell table holding "A" before its paragraph; changed, the cell's
            // paragraph is centred or its run bold.
            let doc = |changed: bool| {
                let mut s = session_with_note("Body paragraph.", "note text", endnote);
                let id = note_id(&s.doc);
                let mut para = Paragraph::with_text("A", CharProps::default());
                // Only the run: its paragraph mark stays as it was.
                para.runs[0].props.bold = (changed && bold).then_some(true);
                if changed && !bold {
                    para.props.align = Some(Align::Center);
                }
                let mut t = nested_leaf_table(0, false);
                t.rows[0].cells[0] = Cell { blocks: vec![para_block(para)], ..Cell::with_text("") };
                s.doc.parts.get_mut(&id).unwrap().blocks.insert(0, Arc::new(Block::Table(t)));
                s.doc
            };
            let cell_para = |d: &Document| d.parts[&note_id(d)].blocks[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap().clone();
            for accept in [false, true] {
                let tag = format!("note-cell-fmt-{endnote}-{bold}-{accept}");
                let (mut s, r) = compare_saved_json(&tag, doc(false), &doc(true), json!({"author": "Comparer"}));
                let p = cell_para(&s.doc);
                let recorded = if bold { p.runs[0].props.fmt_change.is_some() } else { p.props.fmt_change.is_some() };
                assert!(recorded, "endnote {endnote}, bold {bold}: the cell's formatting change is recorded: {r}");
                let list = s.run("review.changes", &json!({})).unwrap();
                let list = list.as_array().unwrap();
                let at =
                    |off| crate::cmd::pos_json(&Pos { story: StoryRef::Part(note_id(&s.doc)), path: wordcraft_doc::Path(vec![0, 0, 0, 0]), off });
                assert_eq!(list.len(), 1, "endnote {endnote}, bold {bold}: one change lists: {list:?}");
                let c = &list[0];
                assert!(c["kind"] == "format" && c["start"] == at(0) && c["end"] == at(1), "endnote {endnote}, bold {bold}: over \"A\": {c}");
                assert_eq!(c["text"], "A");

                s.run(if accept { "review.acceptAll" } else { "review.rejectAll" }, &json!({})).unwrap();
                let p = cell_para(&s.doc);
                assert!(p.props.fmt_change.is_none() && p.runs.iter().all(|r| r.props.fmt_change.is_none()));
                if bold {
                    assert_eq!(p.props_of_char(0).bold == Some(true), accept, "endnote {endnote}, accept {accept}: bold");
                } else {
                    assert_eq!(p.props.align == Some(Align::Center), accept, "endnote {endnote}, accept {accept}: alignment");
                }
                assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
            }
        }
    }
}

/// The Reviewing Pane lists the table, row and cell changes Compare records on the deepest table
/// Accept All and Reject All resolve (`MAX_DEPTH`), whose cell paragraphs lie past the paragraph
/// walk, as well as one level up; Reject All and Accept All still resolve them at both depths.
#[test]
fn compare_lists_table_changes_at_the_deepest_resolvable_level() {
    use wordcraft_doc::props::Align;
    let deepest = crate::cmd::fmt_revisions::MAX_DEPTH;
    for wrappers in [deepest - 1, deepest] {
        let doc = |changed: bool| {
            let mut d = Document::from_text("x");
            d.body = vec![Arc::new(Block::Table(nested_leaf_table(wrappers, changed))), para_block(Paragraph::new())];
            d
        };
        for accept in [false, true] {
            let tag = format!("deep-list-{wrappers}-{accept}");
            let (mut s, _) = compare_saved_json(&tag, doc(false), &doc(true), json!({"author": "Comparer"}));
            let leaf = nested_leaf(&s.doc, wrappers);
            assert!(leaf.props.fmt_change.is_some(), "{wrappers} wrappers: the leaf table's change is recorded");
            let list = s.run("review.changes", &json!({})).unwrap();
            let list = list.as_array().unwrap();
            assert_eq!(list.len(), 3, "{wrappers} wrappers: the table, row and cell changes list: {list:?}");
            let leaf_para = list[0]["start"]["path"].as_array().unwrap().len();
            assert!(
                list.iter().all(|c| c["kind"] == "format" && c["start"]["path"].as_array().unwrap().len() == leaf_para),
                "{wrappers} wrappers: every change is at the leaf cell: {list:?}"
            );
            assert_eq!(leaf_para, 3 * wrappers + 4, "{wrappers} wrappers: at the leaf cell's paragraph: {list:?}");

            s.run(if accept { "review.acceptAll" } else { "review.rejectAll" }, &json!({})).unwrap();
            let leaf = nested_leaf(&s.doc, wrappers);
            assert!(leaf.props.fmt_change.is_none() && leaf.rows[0].props.fmt_change.is_none() && leaf.rows[0].cells[0].props.fmt_change.is_none());
            assert_eq!(leaf.props.align == Some(Align::Center), accept, "{wrappers} wrappers, accept {accept}: alignment");
            assert_eq!(leaf.rows[0].props.cant_split, accept, "{wrappers} wrappers, accept {accept}: cantSplit");
            assert_eq!(leaf.rows[0].cells[0].props.shading.is_some(), accept, "{wrappers} wrappers, accept {accept}: shading");
            assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
        }
    }
}

/// Verifies that paired CJK paragraphs diff by character by default when within MAX_CHAR_DIFF.
#[test]
fn compare_paired_cjk_paragraphs_diff_by_character_without_explicit_option() {
    let orig = Document::from_text("会议改到周三下午。");
    let rev = Document::from_text("会议改到周四下午。");

    let mut s = Session::new(orig);
    let path = std::env::temp_dir().join(format!("wc-compare-cjk-default-{}.docx", std::process::id()));
    crate::io::save_path(&path, &rev).unwrap();
    s.run("review.compare", &json!({"path": path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&path);

    let p = s.doc.body[0].as_para().unwrap();
    let runs: Vec<_> = p.run_ranges().map(|(r, props)| (&p.text[r], props.ins, props.del)).collect();

    assert!(runs.iter().any(|(t, _, del)| *t == "三" && del.is_some()), "三 must be marked as deleted");
    assert!(runs.iter().any(|(t, ins, _)| *t == "四" && ins.is_some()), "四 must be marked as inserted");
    assert!(runs.iter().any(|(t, ins, del)| t.contains("会议改到周") && ins.is_none() && del.is_none()));
    assert!(runs.iter().any(|(t, ins, del)| t.contains("下午。") && ins.is_none() && del.is_none()));
}

/// Single-pass run formatting on matched table cells must handle misaligned run boundaries
/// (including multibyte UTF-8 text and partial unchanged overlaps) and many alternating runs in
/// both directions, reporting one change and round-tripping both Accept All and Reject All to
/// the exact revised and original bodies.
#[test]
fn compare_matched_table_cell_misaligned_and_alternating_runs_both_directions() {
    use wordcraft_doc::Run;
    use wordcraft_doc::table::{Cell, Row, Table};

    let cell_doc = |p: Paragraph| -> Document {
        let table = Table {
            grid: vec![100.0],
            rows: vec![Row { cells: vec![Cell { blocks: vec![para_block(p)], ..Default::default() }], ..Default::default() }],
            ..Default::default()
        };
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(table)), para_block(Paragraph::new())];
        d
    };

    // 1. Misaligned run boundaries on multibyte text (2-char runs in A vs 3-char runs in B),
    // with some overlapping slices identical and others differing.
    let chars: Vec<char> = "éàü中文字αβγδXY".chars().collect();
    let text: String = chars.iter().collect();
    let mut pa = Paragraph::new();
    pa.text = text.clone();
    for (idx, chunk) in chars.chunks(2).enumerate() {
        let len: usize = chunk.iter().map(|c| c.len_utf8()).sum();
        pa.runs.push(Run { len, props: CharProps { bold: Some(idx % 2 == 0), italic: Some(idx % 3 == 0), ..Default::default() } });
    }
    let mut pb = Paragraph::new();
    pb.text = text;
    for (idx, chunk) in chars.chunks(3).enumerate() {
        let len: usize = chunk.iter().map(|c| c.len_utf8()).sum();
        pb.runs
            .push(Run { len, props: CharProps { bold: Some(idx % 2 == 0), italic: Some(idx == 0), strike: Some(idx == 2), ..Default::default() } });
    }
    let doc_a = cell_doc(pa);
    let doc_b = cell_doc(pb);

    for (label, orig, rev) in [("misaligned_ab", &doc_a, &doc_b), ("misaligned_ba", &doc_b, &doc_a)] {
        let (s, res) = compare_saved_json(label, orig.clone(), rev, json!({}));
        assert_eq!(res["changes"].as_u64(), Some(1), "{label}: expected one change");

        let mut accept = Session::new(s.doc.clone());
        accept.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(accept.doc.body, rev.body, "{label}: Accept All must match revised body");

        let mut reject = Session::new(s.doc.clone());
        reject.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(reject.doc.body, orig.body, "{label}: Reject All must match original body");
    }

    // 2. Many alternating-bold 1-char runs with italic flipped across the whole cell.
    let alternating = |n: usize, italic: bool| -> Document {
        let mut p = Paragraph::new();
        p.text = "x".repeat(n);
        p.runs = (0..n).map(|i| Run { len: 1, props: CharProps { bold: Some(i % 2 == 0), italic: Some(italic), ..Default::default() } }).collect();
        cell_doc(p)
    };
    let n = 250;
    let alt_a = alternating(n, false);
    let alt_b = alternating(n, true);

    let (_, same_res) = compare_saved_json("alt_aa", alt_a.clone(), &alt_a, json!({}));
    assert_eq!(same_res["changes"].as_u64(), Some(0));

    for (label, orig, rev, orig_italic) in [("alt_ab", &alt_a, &alt_b, false), ("alt_ba", &alt_b, &alt_a, true)] {
        let (s, res) = compare_saved_json(label, orig.clone(), rev, json!({}));
        assert_eq!(res["changes"].as_u64(), Some(1), "{label}: expected one change");

        let cell_para = s.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap();
        assert_eq!(cell_para.runs.len(), n);
        for (i, run) in cell_para.runs.iter().enumerate() {
            let old = &run.props.fmt_change.as_ref().expect("every run should record its original props").old;
            assert_eq!(old.bold, Some(i % 2 == 0));
            assert_eq!(old.italic, Some(orig_italic));
        }

        let mut accept = Session::new(s.doc.clone());
        accept.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(accept.doc.body, rev.body, "{label}: Accept All must match revised body");

        let mut reject = Session::new(s.doc.clone());
        reject.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(reject.doc.body, orig.body, "{label}: Reject All must match original body");
    }
}

/// #5861: Verifies that WordBuilder borrows source text and CharProps references without cloning.
#[test]
fn compare_tokens_borrow_source_text_and_char_props_without_cloning() {
    let mut p = Paragraph::with_text("alpha beta gamma", CharProps::default());
    let _ = p.format(6, 8, &|c| c.bold = Some(true));
    let (count, borrowed, single_run, tok_size) = super::token_borrowing_stats(&p, false);
    assert_eq!(count, 3);
    assert_eq!(borrowed, 3);
    assert_eq!(single_run, 2);
    assert!(tok_size < std::mem::size_of::<CharProps>());

    let mut orig = Document::from_text("prepost keep");
    if let Block::Para(para) = Arc::make_mut(&mut orig.body[0]) {
        let _ = para.insert_object(
            3,
            InlineObject::Field { instr: "DATE".into(), result: "X".into(), locked: false, dirty: false, code: false, form: String::new() },
            &CharProps { bold: Some(true), ..Default::default() },
        );
    }
    let mut s = Session::new(orig);
    s.run("review.compare", &json!({"text": "other keep"})).unwrap();
    let compared = s.doc.body[0].as_para().unwrap();
    assert!(compared.run_ranges().any(|(r, c)| c.del.is_some() && compared.text[r].contains('X')));
    assert!(compared.run_ranges().any(|(r, c)| c.del.is_some() && c.bold == Some(true) && compared.text[r].contains('X')));
    assert!(compared.run_ranges().any(|(r, c)| c.ins.is_some() && compared.text[r].contains("other")));
}

/// A Latin paragraph that merely contains a full-width colon and a short CJK name must still
/// diff by word: the changed word is marked whole, not split into sub-word fragments (#10471).
#[test]
fn compare_latin_paragraph_with_cjk_name_and_fullwidth_colon_diffs_by_word() {
    let mut s = Session::new(Document::from_text("Please ask 张伟 to file the budget： today."));
    s.run("review.compare", &json!({"text": "Please ask 张伟 to file the budgets： today."})).unwrap();

    let p = s.doc.body[0].as_para().unwrap();
    let marked = |pick: fn(&wordcraft_doc::CharProps) -> bool| -> String {
        p.run_ranges().filter(|(_, c)| pick(c)).map(|(r, _)| p.text[r].to_string()).collect()
    };
    let deleted = marked(|c| c.del.is_some());
    let inserted = marked(|c| c.ins.is_some());
    let unmarked = marked(|c| c.ins.is_none() && c.del.is_none());

    assert!(deleted.contains("budget："), "the whole original word must be deleted, got {deleted:?}");
    assert!(inserted.contains("budgets："), "the whole revised word must be inserted, got {inserted:?}");
    assert!(!unmarked.contains("budget"), "no part of the changed word stays unmarked, got {unmarked:?}");
    assert!(unmarked.contains("Please ask 张伟 to file the"), "unchanged text stays plain, got {unmarked:?}");
    assert!(unmarked.contains("today."), "unchanged text stays plain, got {unmarked:?}");
}

/// An explicit `"level": "word"` is honoured even for a purely CJK paragraph, which by
/// default diffs by character: with no spaces the paragraph is one word token, so it is
/// marked as a whole instead of character by character (#10471).
#[test]
fn compare_explicit_word_level_is_honoured_for_cjk_paragraphs() {
    let mut s = Session::new(Document::from_text("会议改到周三下午。"));
    let r = s.run("review.compare", &json!({"text": "会议改到周四下午。", "level": "word"})).unwrap();
    assert_eq!(r["characterFallback"].as_u64(), Some(0));
    let not_honoured = r["notHonoured"].as_array().expect("notHonoured array");
    assert!(!not_honoured.iter().any(|v| v == "level"), "explicit word level must not be reported as not honoured");

    let p = s.doc.body[0].as_para().unwrap();
    let marked = |pick: fn(&wordcraft_doc::CharProps) -> bool| -> String {
        p.run_ranges().filter(|(_, c)| pick(c)).map(|(r, _)| p.text[r].to_string()).collect()
    };
    let deleted = marked(|c| c.del.is_some());
    let inserted = marked(|c| c.ins.is_some());
    let unmarked = marked(|c| c.ins.is_none() && c.del.is_none());

    assert!(deleted.contains("三"), "the original paragraph is deleted as one word, got {deleted:?}");
    assert!(inserted.contains("四"), "the revised paragraph is inserted as one word, got {inserted:?}");
    assert!(!unmarked.contains("会议"), "word level leaves no character-matched fragment unmarked, got {unmarked:?}");
}
