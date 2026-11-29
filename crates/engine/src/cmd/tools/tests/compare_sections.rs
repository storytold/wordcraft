//! Regression tests for #6276: deleted sections must not leave their header/footer parts live and
//! referenced in Compare output, while surviving sections (including a surviving final section)
//! keep their headers, footers, variants, `title_page`, and link-to-previous chains intact.

use super::*;
use std::collections::BTreeSet;
use wordcraft_doc::PartKind;
use wordcraft_doc::section::{HeaderSet, SectionProps};

/// Adds a single-paragraph header or footer story to `doc` and returns its part ID.
fn add_hf(doc: &mut Document, footer: bool, text: &str) -> u32 {
    let kind = if footer { PartKind::Footer } else { PartKind::Header };
    let mut p = Paragraph::new();
    let _ = p.insert_text(0, text, &CharProps::default());
    doc.add_part(kind, vec![Arc::new(Block::Para(p))])
}

/// Builds an empty paragraph carrying a section break with `props`.
fn break_para(props: SectionProps) -> Arc<Block> {
    let mut p = Paragraph::new();
    p.section = Some(Box::new(props));
    Arc::new(Block::Para(p))
}

/// Builds a plain text paragraph block.
fn text_para(text: &str) -> Arc<Block> {
    let mut p = Paragraph::new();
    let _ = p.insert_text(0, text, &CharProps::default());
    Arc::new(Block::Para(p))
}

/// Every header/footer part ID referenced directly by any section in `doc`.
fn referenced_hf_ids(doc: &Document) -> BTreeSet<u32> {
    let mut ids = BTreeSet::new();
    for (_, sec) in doc.sections() {
        for set in [&sec.headers, &sec.footers] {
            for id in [set.default, set.first, set.even].into_iter().flatten() {
                ids.insert(id);
            }
        }
    }
    ids
}

/// Every `PartKind::Header | PartKind::Footer` ID stored in `doc.parts`.
fn stored_hf_ids(doc: &Document) -> BTreeSet<u32> {
    doc.parts.iter().filter(|(_, p)| matches!(p.kind, PartKind::Header | PartKind::Footer)).map(|(&id, _)| id).collect()
}

/// Asserts that every section header/footer reference resolves to a real part in `doc.parts` and
/// no unreferenced header/footer part is orphaned in `doc.parts`.
fn assert_no_dangling_or_orphaned_hf(doc: &Document, label: &str) {
    let refs = referenced_hf_ids(doc);
    let stored = stored_hf_ids(doc);
    for id in &refs {
        let part = doc.parts.get(id).unwrap_or_else(|| panic!("{label}: dangling header/footer ref {id}"));
        assert!(
            matches!(part.kind, PartKind::Header | PartKind::Footer),
            "{label}: section ref {id} points to non-header/footer part {:?}",
            part.kind
        );
    }
    assert_eq!(refs, stored, "{label}: stored header/footer parts must match referenced parts exactly");
}

/// Live (non-deleted) plain text of a story part.
fn live_part_text(doc: &Document, id: u32) -> String {
    let Some(part) = doc.parts.get(&id) else { return String::new() };
    part.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.final_text()).collect::<Vec<_>>().join("\n")
}

/// Asserts that every paragraph in header/footer `id` has all runs and its paragraph mark marked deleted.
fn assert_part_wholly_deleted(doc: &Document, id: u32, label: &str) {
    let part = doc.parts.get(&id).unwrap_or_else(|| panic!("{label}: missing part {id}"));
    assert!(!part.blocks.is_empty(), "{label}: part {id} has blocks");
    for b in &part.blocks {
        let p = b.as_para().unwrap_or_else(|| panic!("{label}: expected paragraph in part {id}"));
        assert!(p.mark.del.is_some(), "{label}: part {id} paragraph mark must carry del");
        assert!(p.runs.iter().all(|r| r.props.del.is_some()), "{label}: all runs in deleted part {id} must carry del");
        assert!(p.final_text().is_empty(), "{label}: deleted part {id} must have no live text");
    }
}

/// Asserts that header/footer `id` has live, unmarked text equal to `expected`.
fn assert_part_live(doc: &Document, id: u32, expected: &str, label: &str) {
    let part = doc.parts.get(&id).unwrap_or_else(|| panic!("{label}: missing part {id}"));
    for b in &part.blocks {
        let p = b.as_para().unwrap_or_else(|| panic!("{label}: expected paragraph in part {id}"));
        assert!(p.mark.del.is_none() && p.mark.ins.is_none(), "{label}: live part {id} mark must be unmarked");
        assert!(p.runs.iter().all(|r| r.props.del.is_none() && r.props.ins.is_none()), "{label}: live part {id} runs must be unmarked");
    }
    assert_eq!(live_part_text(doc, id), expected, "{label}: live part {id} text");
}

/// Saves `rev` to disk, compares `base` against `rev` with baseline options, and also returns the
/// DOCX-roundtripped compared document.
fn compare_and_roundtrip(tmp: &TempTestDir, tag: &str, base: Document, rev: &Document) -> (Document, Document) {
    let rev_path = tmp.path(&format!("{tag}-rev.docx"));
    let cmp_path = tmp.path(&format!("{tag}-cmp.docx"));
    crate::io::save_path(&rev_path, rev).unwrap();
    let mut s = Session::new(base);
    s.run(
        "review.compare",
        &json!({
            "path": rev_path.to_string_lossy(),
            "caseChanges": true,
            "whiteSpace": true,
            "formatting": true,
            "level": "word",
            "showIn": "new",
        }),
    )
    .unwrap();
    crate::io::save_path(&cmp_path, &s.doc).unwrap();
    let reopened = crate::io::open_path(&cmp_path).unwrap();
    (s.doc, reopened)
}

/// Runs Accept All or Reject All on `doc`, saves/reopens through DOCX, and returns the result.
fn resolve_and_roundtrip(tmp: &TempTestDir, tag: &str, doc: Document, accept: bool) -> Document {
    let mut s = Session::new(doc);
    let cmd = if accept { "review.acceptAll" } else { "review.rejectAll" };
    s.run(cmd, &json!({})).unwrap();
    let path = tmp.path(&format!("{tag}-{}.docx", if accept { "acc" } else { "rej" }));
    crate::io::save_path(&path, &s.doc).unwrap();
    crate::io::open_path(&path).unwrap()
}

/// #6276 floor case: revised removes section 2 (and its header "Second Section Header").
/// Compare output must not leave "Second Section Header" as live text, Accept All must equal
/// revised (no headerReference or header part), and Reject All must restore the original.
#[test]
fn deleted_final_section_header_does_not_survive_live_and_roundtrips_accept_reject() {
    let tmp = TempTestDir::new("wc-cmp-6276-floor");

    let mut base = Document::new();
    base.body = vec![
        text_para("The committee reviewed the draft agreement on Tuesday and approved the revised budget for the coming fiscal year."),
        break_para(SectionProps::default()),
        text_para("A second paragraph follows the first without any changes."),
    ];
    let h2 = add_hf(&mut base, false, "Second Section Header");
    base.last_section.headers.default = Some(h2);

    let mut rev = Document::new();
    rev.body = vec![
        text_para("The committee reviewed the draft agreement on Tuesday and approved the revised budget for the coming fiscal year."),
        text_para("A second paragraph follows the first without any changes."),
    ];

    let (compared, reopened) = compare_and_roundtrip(&tmp, "floor", base.clone(), &rev);
    for (label, doc) in [("in-memory", &compared), ("reopened", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        // No live header text survives anywhere in the compared document.
        for id in stored_hf_ids(doc) {
            assert_part_wholly_deleted(doc, id, label);
            assert!(!live_part_text(doc, id).contains("Second Section Header"), "{label}: deleted section header must not survive as live text");
        }
        // The deleted section break is tracked on the break paragraph.
        let brk = doc.body[1].as_para().unwrap();
        assert!(brk.section.is_some() && brk.mark.del.is_some(), "{label}: section break deletion must be tracked");
    }

    // Accept All on reopened DOCX equals revised: 1 section, no headerReference, no header parts.
    let accepted = resolve_and_roundtrip(&tmp, "floor", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 1);
    assert_eq!(accepted.last_section.headers, HeaderSet::default());
    assert!(stored_hf_ids(&accepted).is_empty(), "Accept All must leave zero header/footer parts");

    // Reject All on reopened DOCX equals original: 2 sections, section 1 empty, section 2 has live header.
    let rejected = resolve_and_roundtrip(&tmp, "floor", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 2);
    assert_eq!(rejected.sections()[0].1.headers, HeaderSet::default());
    let rej_h2 = rejected.last_section.headers.default.expect("Reject All restores section 2 header");
    assert_part_live(&rejected, rej_h2, "Second Section Header", "reject");
    assert_no_dangling_or_orphaned_hf(&rejected, "reject");
}

/// #6276: Deleting the final section when both sections have default, first-page, and even-page
/// headers and footers plus differing `title_page` settings preserves all 6 surviving variants and
/// `title_page`, marks all 6 deleted-section variants deleted, and round-trips Accept/Reject.
#[test]
fn deleted_final_section_preserves_surviving_headers_footers_variants_and_title_page() {
    let tmp = TempTestDir::new("wc-cmp-6276-variants");

    let mut base = Document::new();
    base.settings.even_odd_headers = true;
    let s0_hd = add_hf(&mut base, false, "S0 Default Header");
    let s0_hf = add_hf(&mut base, false, "S0 First Header");
    let s0_he = add_hf(&mut base, false, "S0 Even Header");
    let s0_fd = add_hf(&mut base, true, "S0 Default Footer");
    let s0_ff = add_hf(&mut base, true, "S0 First Footer");
    let s0_fe = add_hf(&mut base, true, "S0 Even Footer");
    let s0 = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(s0_hd), first: Some(s0_hf), even: Some(s0_he) },
        footers: HeaderSet { default: Some(s0_fd), first: Some(s0_ff), even: Some(s0_fe) },
        ..SectionProps::default()
    };
    let s1_hd = add_hf(&mut base, false, "S1 Deleted Default Header");
    let s1_hf = add_hf(&mut base, false, "S1 Deleted First Header");
    let s1_he = add_hf(&mut base, false, "S1 Deleted Even Header");
    let s1_fd = add_hf(&mut base, true, "S1 Deleted Default Footer");
    let s1_ff = add_hf(&mut base, true, "S1 Deleted First Footer");
    let s1_fe = add_hf(&mut base, true, "S1 Deleted Even Footer");
    base.body = vec![text_para("Section one body."), break_para(s0), text_para("Section two body.")];
    base.last_section = SectionProps {
        title_page: false,
        headers: HeaderSet { default: Some(s1_hd), first: Some(s1_hf), even: Some(s1_he) },
        footers: HeaderSet { default: Some(s1_fd), first: Some(s1_ff), even: Some(s1_fe) },
        ..SectionProps::default()
    };

    let mut rev = Document::new();
    rev.settings.even_odd_headers = true;
    let r0_hd = add_hf(&mut rev, false, "S0 Default Header");
    let r0_hf = add_hf(&mut rev, false, "S0 First Header");
    let r0_he = add_hf(&mut rev, false, "S0 Even Header");
    let r0_fd = add_hf(&mut rev, true, "S0 Default Footer");
    let r0_ff = add_hf(&mut rev, true, "S0 First Footer");
    let r0_fe = add_hf(&mut rev, true, "S0 Even Footer");
    rev.body = vec![text_para("Section one body."), text_para("Section two body.")];
    rev.last_section = SectionProps {
        title_page: true,
        headers: HeaderSet { default: Some(r0_hd), first: Some(r0_hf), even: Some(r0_he) },
        footers: HeaderSet { default: Some(r0_fd), first: Some(r0_ff), even: Some(r0_fe) },
        ..SectionProps::default()
    };

    let (compared, reopened) = compare_and_roundtrip(&tmp, "variants", base, &rev);
    for (label, doc) in [("in-memory", &compared), ("reopened", &reopened)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        // Surviving section 0 parts remain completely live.
        let sec0 = doc.sections()[0].1;
        assert_part_live(doc, sec0.headers.default.unwrap(), "S0 Default Header", label);
        assert_part_live(doc, sec0.headers.first.unwrap(), "S0 First Header", label);
        assert_part_live(doc, sec0.headers.even.unwrap(), "S0 Even Header", label);
        assert_part_live(doc, sec0.footers.default.unwrap(), "S0 Default Footer", label);
        assert_part_live(doc, sec0.footers.first.unwrap(), "S0 First Footer", label);
        assert_part_live(doc, sec0.footers.even.unwrap(), "S0 Even Footer", label);
        // Deleted section 1 parts are wholly deleted (no live text).
        let last = &doc.last_section;
        for id in [last.headers.default, last.headers.first, last.headers.even, last.footers.default, last.footers.first, last.footers.even]
            .into_iter()
            .flatten()
        {
            assert_part_wholly_deleted(doc, id, label);
        }
        assert!(last.title_page, "{label}: last_section carries surviving title_page=true");
        assert!(last.fmt_change.as_ref().is_some_and(|ch| !ch.old.title_page), "{label}: sectPrChange preserves old title_page=false");
    }

    let accepted = resolve_and_roundtrip(&tmp, "variants", reopened.clone(), true);
    assert_eq!(accepted.sections().len(), 1);
    assert!(accepted.last_section.title_page, "Accept All keeps surviving section title_page=true");
    assert_no_dangling_or_orphaned_hf(&accepted, "accept");
    assert_eq!(stored_hf_ids(&accepted).len(), 6, "Accept All keeps exactly the 6 surviving header/footer parts");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "S0 Default Header", "accept");
    assert_part_live(&accepted, accepted.last_section.headers.first.unwrap(), "S0 First Header", "accept");
    assert_part_live(&accepted, accepted.last_section.headers.even.unwrap(), "S0 Even Header", "accept");
    assert_part_live(&accepted, accepted.last_section.footers.default.unwrap(), "S0 Default Footer", "accept");
    assert_part_live(&accepted, accepted.last_section.footers.first.unwrap(), "S0 First Footer", "accept");
    assert_part_live(&accepted, accepted.last_section.footers.even.unwrap(), "S0 Even Footer", "accept");

    let rejected = resolve_and_roundtrip(&tmp, "variants", reopened, false);
    assert_eq!(rejected.sections().len(), 2);
    assert!(rejected.sections()[0].1.title_page, "Reject All restores section 0 title_page=true");
    assert!(!rejected.last_section.title_page, "Reject All restores section 1 title_page=false");
    assert_no_dangling_or_orphaned_hf(&rejected, "reject");
    assert_eq!(stored_hf_ids(&rejected).len(), 12, "Reject All restores all 12 header/footer parts");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "S1 Deleted Default Header", "reject");
    assert_part_live(&rejected, rejected.last_section.footers.even.unwrap(), "S1 Deleted Even Footer", "reject");
}

/// #6276: Deleting the FIRST section marks its own header and footer deleted when the surviving
/// second section has its own, and leaves surviving section 2 untouched.
#[test]
fn deleted_first_section_marks_own_header_footer_deleted_and_keeps_surviving() {
    let tmp = TempTestDir::new("wc-cmp-6276-first");

    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "First Section Header");
    let f0 = add_hf(&mut base, true, "First Section Footer");
    let h1 = add_hf(&mut base, false, "Second Section Header");
    let f1 = add_hf(&mut base, true, "Second Section Footer");
    let s0 = SectionProps {
        headers: HeaderSet { default: Some(h0), ..Default::default() },
        footers: HeaderSet { default: Some(f0), ..Default::default() },
        ..SectionProps::default()
    };
    base.body = vec![text_para("Intro section text."), break_para(s0), text_para("Main surviving text.")];
    base.last_section.headers.default = Some(h1);
    base.last_section.footers.default = Some(f1);

    let mut rev = Document::new();
    let rh1 = add_hf(&mut rev, false, "Second Section Header");
    let rf1 = add_hf(&mut rev, true, "Second Section Footer");
    rev.body = vec![text_para("Main surviving text.")];
    rev.last_section.headers.default = Some(rh1);
    rev.last_section.footers.default = Some(rf1);

    let (_, reopened) = compare_and_roundtrip(&tmp, "first", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "first-reopened");
    let sec0 = reopened.sections()[0].1;
    assert_part_wholly_deleted(&reopened, sec0.headers.default.unwrap(), "first-hdr");
    assert_part_wholly_deleted(&reopened, sec0.footers.default.unwrap(), "first-ftr");
    assert_part_live(&reopened, reopened.last_section.headers.default.unwrap(), "Second Section Header", "surv-hdr");
    assert_part_live(&reopened, reopened.last_section.footers.default.unwrap(), "Second Section Footer", "surv-ftr");

    let accepted = resolve_and_roundtrip(&tmp, "first", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 1);
    assert_no_dangling_or_orphaned_hf(&accepted, "first-accept");
    assert_eq!(stored_hf_ids(&accepted).len(), 2);
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Second Section Header", "first-accept-hdr");
    assert_part_live(&accepted, accepted.last_section.footers.default.unwrap(), "Second Section Footer", "first-accept-ftr");

    let rejected = resolve_and_roundtrip(&tmp, "first", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&rejected, "first-reject");
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "First Section Header", "first-reject-h0");
    assert_part_live(&rejected, rejected.sections()[0].1.footers.default.unwrap(), "First Section Footer", "first-reject-f0");
    assert_part_live(&rejected, rejected.last_section.headers.default.unwrap(), "Second Section Header", "first-reject-h1");
    assert_part_live(&rejected, rejected.last_section.footers.default.unwrap(), "Second Section Footer", "first-reject-f1");
}

/// #6276: Deleting the first section when the surviving second section inherited its header via
/// link-to-previous (`headers.default == None`) keeps the shared header live so Accept All absorbs
/// it onto the surviving section.
#[test]
fn deleted_first_section_keeps_inherited_linked_to_previous_header() {
    let tmp = TempTestDir::new("wc-cmp-6276-link-inherit");

    let mut base = Document::new();
    let shared_h = add_hf(&mut base, false, "Shared Linked Header");
    let s0 = SectionProps { headers: HeaderSet { default: Some(shared_h), ..Default::default() }, ..SectionProps::default() };
    // Section 1 has `headers.default == None` (linked to previous section 0).
    base.body = vec![text_para("Removed cover section."), break_para(s0), text_para("Surviving section body.")];

    let mut rev = Document::new();
    let rev_h = add_hf(&mut rev, false, "Shared Linked Header");
    rev.body = vec![text_para("Surviving section body.")];
    rev.last_section.headers.default = Some(rev_h);

    let (_, reopened) = compare_and_roundtrip(&tmp, "inherit", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "inherit-reopened");
    assert_part_live(&reopened, reopened.sections()[0].1.headers.default.unwrap(), "Shared Linked Header", "inherit-live");
    assert_eq!(reopened.last_section.headers.default, None, "link-to-previous stays unset until accepted");

    let accepted = resolve_and_roundtrip(&tmp, "inherit", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 1);
    assert_no_dangling_or_orphaned_hf(&accepted, "inherit-accept");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Shared Linked Header", "inherit-accept");

    let rejected = resolve_and_roundtrip(&tmp, "inherit", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 2);
    assert_part_live(&rejected, rejected.sections()[0].1.headers.default.unwrap(), "Shared Linked Header", "inherit-reject");
    assert_eq!(rejected.last_section.headers.default, None);
}

/// #6276: Deleting a middle section (3 -> 2) marks only the middle section's header deleted
/// (including when section 3 was linked to section 2 and re-links to section 1 after deletion),
/// and never leaks foreign part IDs from `revised` onto surviving breaks.
#[test]
fn deleted_middle_section_marks_only_deleted_header_and_handles_relink() {
    let tmp = TempTestDir::new("wc-cmp-6276-middle");

    // Case A: 3 independent sections -> middle section deleted.
    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "Header Zero");
    let h1 = add_hf(&mut base, false, "Header Middle Deleted");
    let h2 = add_hf(&mut base, false, "Header Two");
    let s0 = SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    let s1 = SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };
    base.body = vec![text_para("Section zero."), break_para(s0), text_para("Section one."), break_para(s1), text_para("Section two.")];
    base.last_section.headers.default = Some(h2);

    let mut rev = Document::new();
    let rh0 = add_hf(&mut rev, false, "Header Zero");
    let rh2 = add_hf(&mut rev, false, "Header Two");
    let r0 = SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..SectionProps::default() };
    rev.body = vec![text_para("Section zero."), break_para(r0), text_para("Section two.")];
    rev.last_section.headers.default = Some(rh2);

    let (_, reopened) = compare_and_roundtrip(&tmp, "mid-indep", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "mid-indep-reopened");
    let secs = reopened.sections();
    assert_eq!(secs.len(), 3);
    assert_part_live(&reopened, secs[0].1.headers.default.unwrap(), "Header Zero", "mid-s0");
    assert_part_wholly_deleted(&reopened, secs[1].1.headers.default.unwrap(), "mid-s1");
    assert_part_live(&reopened, secs[2].1.headers.default.unwrap(), "Header Two", "mid-s2");

    let accepted = resolve_and_roundtrip(&tmp, "mid-indep", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&accepted, "mid-indep-accept");
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "Header Zero", "mid-acc-s0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "Header Two", "mid-acc-s1");

    let rejected = resolve_and_roundtrip(&tmp, "mid-indep", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 3);
    assert_part_live(&rejected, rejected.sections()[1].1.headers.default.unwrap(), "Header Middle Deleted", "mid-rej-s1");

    // Case B: Section 2 was linked to Section 1 (`None`), Section 1 is deleted, and in revised
    // Section 2 stays linked (`None`, now inheriting Section 0's header instead of Section 1's).
    let mut base_b = Document::new();
    let bh0 = add_hf(&mut base_b, false, "Header Zero");
    let bh1 = add_hf(&mut base_b, false, "Header One Override");
    let bs0 = SectionProps { headers: HeaderSet { default: Some(bh0), ..Default::default() }, ..SectionProps::default() };
    let bs1 = SectionProps { headers: HeaderSet { default: Some(bh1), ..Default::default() }, ..SectionProps::default() };
    base_b.body = vec![text_para("Section zero."), break_para(bs0), text_para("Section one."), break_para(bs1), text_para("Section two.")];
    // `last_section.headers.default == None` -> inherits `bh1` in `base_b`.

    let mut rev_b = Document::new();
    let rbh0 = add_hf(&mut rev_b, false, "Header Zero");
    let rbs0 = SectionProps { headers: HeaderSet { default: Some(rbh0), ..Default::default() }, ..SectionProps::default() };
    rev_b.body = vec![text_para("Section zero."), break_para(rbs0), text_para("Section two.")];
    // `last_section.headers.default == None` -> inherits `rbh0` in `rev_b`.

    let (_, reopened_b) = compare_and_roundtrip(&tmp, "mid-relink", base_b, &rev_b);
    assert_no_dangling_or_orphaned_hf(&reopened_b, "mid-relink-reopened");
    assert_part_live(&reopened_b, reopened_b.sections()[0].1.headers.default.unwrap(), "Header Zero", "relink-s0");
    assert_part_wholly_deleted(&reopened_b, reopened_b.sections()[1].1.headers.default.unwrap(), "relink-s1");
    assert_eq!(reopened_b.last_section.headers.default, None);

    let accepted_b = resolve_and_roundtrip(&tmp, "mid-relink", reopened_b.clone(), true);
    assert_eq!(accepted_b.sections().len(), 2);
    assert_no_dangling_or_orphaned_hf(&accepted_b, "mid-relink-accept");
    assert_eq!(stored_hf_ids(&accepted_b).len(), 1);
    assert_part_live(&accepted_b, accepted_b.sections()[0].1.headers.default.unwrap(), "Header Zero", "relink-acc-s0");
    assert_eq!(accepted_b.last_section.headers.default, None, "Accept All leaves final section linked to section 0");

    let rejected_b = resolve_and_roundtrip(&tmp, "mid-relink", reopened_b, false);
    assert_eq!(rejected_b.sections().len(), 3);
    assert_part_live(&rejected_b, rejected_b.sections()[1].1.headers.default.unwrap(), "Header One Override", "relink-rej-s1");
    assert_eq!(rejected_b.last_section.headers.default, None);
}

/// #6276: Deleting several sections at once (both middle sections 1 & 2 out of 4, and trailing
/// sections 1 & 2 out of 3) marks every deleted section's header/footer deleted and resolves cleanly.
#[test]
fn multiple_deleted_sections_at_once_mark_all_deleted_parts() {
    let tmp = TempTestDir::new("wc-cmp-6276-multi");

    // 4 -> 2: sections 1 and 2 deleted at once.
    let mut base = Document::new();
    let h0 = add_hf(&mut base, false, "H0");
    let h1 = add_hf(&mut base, false, "H1 Deleted");
    let h2 = add_hf(&mut base, false, "H2 Deleted");
    let f2 = add_hf(&mut base, true, "F2 Deleted");
    let h3 = add_hf(&mut base, false, "H3");
    let s0 = SectionProps { headers: HeaderSet { default: Some(h0), ..Default::default() }, ..SectionProps::default() };
    let s1 = SectionProps { headers: HeaderSet { default: Some(h1), ..Default::default() }, ..SectionProps::default() };
    let s2 = SectionProps {
        headers: HeaderSet { default: Some(h2), ..Default::default() },
        footers: HeaderSet { default: Some(f2), ..Default::default() },
        ..SectionProps::default()
    };
    base.body =
        vec![text_para("Alpha."), break_para(s0), text_para("Beta."), break_para(s1), text_para("Gamma."), break_para(s2), text_para("Delta.")];
    base.last_section.headers.default = Some(h3);

    let mut rev = Document::new();
    let rh0 = add_hf(&mut rev, false, "H0");
    let rh3 = add_hf(&mut rev, false, "H3");
    let r0 = SectionProps { headers: HeaderSet { default: Some(rh0), ..Default::default() }, ..SectionProps::default() };
    rev.body = vec![text_para("Alpha."), break_para(r0), text_para("Delta.")];
    rev.last_section.headers.default = Some(rh3);

    let (_, reopened) = compare_and_roundtrip(&tmp, "multi-4to2", base.clone(), &rev);
    assert_no_dangling_or_orphaned_hf(&reopened, "4to2-reopened");
    let secs = reopened.sections();
    assert_eq!(secs.len(), 4);
    assert_part_live(&reopened, secs[0].1.headers.default.unwrap(), "H0", "4to2-s0");
    assert_part_wholly_deleted(&reopened, secs[1].1.headers.default.unwrap(), "4to2-s1");
    assert_part_wholly_deleted(&reopened, secs[2].1.headers.default.unwrap(), "4to2-s2-h");
    assert_part_wholly_deleted(&reopened, secs[2].1.footers.default.unwrap(), "4to2-s2-f");
    assert_part_live(&reopened, secs[3].1.headers.default.unwrap(), "H3", "4to2-s3");

    let accepted = resolve_and_roundtrip(&tmp, "multi-4to2", reopened.clone(), true);
    assert_eq!(accepted.plain_text(StoryRef::Body), rev.plain_text(StoryRef::Body));
    assert_eq!(accepted.sections().len(), 2);
    assert_eq!(stored_hf_ids(&accepted).len(), 2);
    assert_part_live(&accepted, accepted.sections()[0].1.headers.default.unwrap(), "H0", "4to2-acc-0");
    assert_part_live(&accepted, accepted.last_section.headers.default.unwrap(), "H3", "4to2-acc-1");

    let rejected = resolve_and_roundtrip(&tmp, "multi-4to2", reopened, false);
    assert_eq!(rejected.plain_text(StoryRef::Body), base.plain_text(StoryRef::Body));
    assert_eq!(rejected.sections().len(), 4);
    assert_eq!(stored_hf_ids(&rejected).len(), 5);

    // 3 -> 1: trailing sections 1 and 2 deleted at once, keeping section 0's header.
    let mut base3 = Document::new();
    let bh0 = add_hf(&mut base3, false, "Keep Header Zero");
    let bh1 = add_hf(&mut base3, false, "Drop Header One");
    let bh2 = add_hf(&mut base3, false, "Drop Header Two");
    let bs0 = SectionProps { headers: HeaderSet { default: Some(bh0), ..Default::default() }, ..SectionProps::default() };
    let bs1 = SectionProps { headers: HeaderSet { default: Some(bh1), ..Default::default() }, ..SectionProps::default() };
    base3.body = vec![text_para("Keep A."), break_para(bs0), text_para("Keep B."), break_para(bs1), text_para("Keep C.")];
    base3.last_section.headers.default = Some(bh2);

    let mut rev1 = Document::new();
    let r1h0 = add_hf(&mut rev1, false, "Keep Header Zero");
    rev1.body = vec![text_para("Keep A."), text_para("Keep B."), text_para("Keep C.")];
    rev1.last_section.headers.default = Some(r1h0);

    let (_, reopened3) = compare_and_roundtrip(&tmp, "multi-3to1", base3.clone(), &rev1);
    assert_no_dangling_or_orphaned_hf(&reopened3, "3to1-reopened");
    assert_part_live(&reopened3, reopened3.sections()[0].1.headers.default.unwrap(), "Keep Header Zero", "3to1-s0");
    assert_part_wholly_deleted(&reopened3, reopened3.sections()[1].1.headers.default.unwrap(), "3to1-s1");
    assert_part_wholly_deleted(&reopened3, reopened3.last_section.headers.default.unwrap(), "3to1-s2");

    let accepted3 = resolve_and_roundtrip(&tmp, "multi-3to1", reopened3.clone(), true);
    assert_eq!(accepted3.plain_text(StoryRef::Body), rev1.plain_text(StoryRef::Body));
    assert_eq!(accepted3.sections().len(), 1);
    assert_eq!(stored_hf_ids(&accepted3).len(), 1);
    assert_part_live(&accepted3, accepted3.last_section.headers.default.unwrap(), "Keep Header Zero", "3to1-acc");

    let rejected3 = resolve_and_roundtrip(&tmp, "multi-3to1", reopened3, false);
    assert_eq!(rejected3.plain_text(StoryRef::Body), base3.plain_text(StoryRef::Body));
    assert_eq!(rejected3.sections().len(), 3);
    assert_eq!(stored_hf_ids(&rejected3).len(), 3);
    assert_part_live(&rejected3, rejected3.last_section.headers.default.unwrap(), "Drop Header Two", "3to1-rej");
}

/// Control test for #6276: when no section is deleted (1 -> 1 or 2 -> 2), surviving sections —
/// including a surviving final section whose header differs in `revised` — keep the original's
/// header and footer references live and untouched.
#[test]
fn surviving_final_section_keeps_original_headers_untouched_control() {
    let tmp = TempTestDir::new("wc-cmp-6276-control");

    // 1 -> 1: revised drops the header on the surviving single section.
    let mut base1 = Document::new();
    let bh = add_hf(&mut base1, false, "Original Surviving Header");
    base1.body = vec![text_para("Only paragraph.")];
    base1.last_section.headers.default = Some(bh);

    let mut rev1 = Document::new();
    rev1.body = vec![text_para("Only paragraph.")];

    let (compared1, reopened1) = compare_and_roundtrip(&tmp, "ctrl-1to1", base1, &rev1);
    for (label, doc) in [("ctrl-1to1-mem", &compared1), ("ctrl-1to1-rt", &reopened1)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        let id = doc.last_section.headers.default.expect("surviving final section keeps original header ref");
        assert_part_live(doc, id, "Original Surviving Header", label);
        assert!(doc.last_section.fmt_change.is_none(), "{label}: no spurious sectPrChange on surviving final section");
    }

    // 2 -> 2: both sections survive; revised alters the final section's header and footer.
    let mut base2 = Document::new();
    let b2h0 = add_hf(&mut base2, false, "Sec 0 Original Header");
    let b2h1 = add_hf(&mut base2, false, "Sec 1 Original Header");
    let b2f1 = add_hf(&mut base2, true, "Sec 1 Original Footer");
    let s0 = SectionProps { headers: HeaderSet { default: Some(b2h0), ..Default::default() }, ..SectionProps::default() };
    base2.body = vec![text_para("Part A."), break_para(s0), text_para("Part B.")];
    base2.last_section.headers.default = Some(b2h1);
    base2.last_section.footers.default = Some(b2f1);

    let mut rev2 = Document::new();
    let r2h0 = add_hf(&mut rev2, false, "Sec 0 Original Header");
    let r2h1 = add_hf(&mut rev2, false, "Sec 1 Revised Header");
    let r0 = SectionProps { headers: HeaderSet { default: Some(r2h0), ..Default::default() }, ..SectionProps::default() };
    rev2.body = vec![text_para("Part A."), break_para(r0), text_para("Part B.")];
    rev2.last_section.headers.default = Some(r2h1);

    let (compared2, reopened2) = compare_and_roundtrip(&tmp, "ctrl-2to2", base2, &rev2);
    for (label, doc) in [("ctrl-2to2-mem", &compared2), ("ctrl-2to2-rt", &reopened2)] {
        assert_no_dangling_or_orphaned_hf(doc, label);
        assert_eq!(doc.sections().len(), 2);
        assert_part_live(doc, doc.sections()[0].1.headers.default.unwrap(), "Sec 0 Original Header", label);
        assert_part_live(doc, doc.last_section.headers.default.unwrap(), "Sec 1 Original Header", label);
        assert_part_live(doc, doc.last_section.footers.default.unwrap(), "Sec 1 Original Footer", label);
    }
}
