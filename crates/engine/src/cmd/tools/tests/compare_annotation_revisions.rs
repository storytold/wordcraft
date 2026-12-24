//! Regression tests for #8049: Compare strips source revision records carried inside inline-object
//! annotation properties (Ruby guides, content-control run properties, grouped children, and
//! table/row/cell control wrappers) and ignores them during object equality checks.

use wordcraft_doc::control::{ContentControl, ControlKind, ControlWrap};
use wordcraft_doc::numbering::{AbstractNum, Level, Num};
use wordcraft_doc::para::{GroupChild, RubyAlign, ShapeKind};
use wordcraft_doc::props::{PropChange, Underline};
use wordcraft_doc::section::SectionProps;
use wordcraft_doc::styles::{PartFormat, Style, StyleKind, TablePart, TableStyleParts};
use wordcraft_doc::{PartKind, Revision, Table};

use super::*;

/// Collects every revision index in `doc` that is out of bounds for `doc.revisions` across runs,
/// paragraph marks, paragraph/section/table/row/cell properties, inline-object annotation
/// properties (including Ruby guides, content controls, and grouped children), table/row/cell
/// control wrappers, parts (notes, text boxes, headers/footers…), note separators, glossary
/// blocks, numbering levels (abstract and per-num overrides), and styles (including conditional
/// table-style character properties and document defaults).
///
/// Known limitation: this walker is a bounds check against `doc.revisions.len()`. A foreign
/// revision index that happens to fall within `0..doc.revisions.len()` (silently aliasing an
/// existing revision entry) passes this check; tests must assert absence of foreign revision slots
/// directly on adopted runs/objects/properties to guard against in-range aliasing.
fn collect_dangling_revision_indices(doc: &Document) -> Vec<String> {
    let limit = doc.revisions.len();
    let mut bad = Vec::new();

    let check_rev = |rev: u32, where_: &str, bad: &mut Vec<String>| {
        if (rev as usize) >= limit {
            bad.push(format!("{where_}: rev {rev} >= revisions.len() ({limit})"));
        }
    };

    fn check_char(c: &CharProps, where_: &str, limit: usize, bad: &mut Vec<String>) {
        if let Some(r) = c.ins
            && (r as usize) >= limit
        {
            bad.push(format!("{where_}.ins: rev {r} >= {limit}"));
        }
        if let Some(r) = c.del
            && (r as usize) >= limit
        {
            bad.push(format!("{where_}.del: rev {r} >= {limit}"));
        }
        let mut cur = c.fmt_change.as_deref();
        let mut depth = 0usize;
        while let Some(ch) = cur {
            if (ch.rev as usize) >= limit {
                bad.push(format!("{where_}.fmt_change[{depth}]: rev {} >= {limit}", ch.rev));
            }
            if let Some(r) = ch.old.ins
                && (r as usize) >= limit
            {
                bad.push(format!("{where_}.fmt_change[{depth}].old.ins: rev {r} >= {limit}"));
            }
            if let Some(r) = ch.old.del
                && (r as usize) >= limit
            {
                bad.push(format!("{where_}.fmt_change[{depth}].old.del: rev {r} >= {limit}"));
            }
            cur = ch.old.fmt_change.as_deref();
            depth += 1;
        }
    }

    fn check_control_wrap(wrap: &ControlWrap, where_: &str, limit: usize, bad: &mut Vec<String>) {
        for (i, ctl) in wrap.open.iter().enumerate() {
            if let Some(props) = &ctl.run_props {
                check_char(props, &format!("{where_}.controls.open[{i}].run_props"), limit, bad);
            }
        }
    }

    fn check_object(root: &InlineObject, where_: &str, limit: usize, bad: &mut Vec<String>) {
        let mut stack = vec![(root, where_.to_string())];
        while let Some((obj, loc)) = stack.pop() {
            match obj {
                InlineObject::Ruby { props, .. } => {
                    check_char(props, &format!("{loc}.ruby.props"), limit, bad);
                }
                InlineObject::ControlStart { control } => {
                    if let Some(props) = &control.run_props {
                        check_char(props, &format!("{loc}.control.run_props"), limit, bad);
                    }
                }
                InlineObject::Group { children, .. } => {
                    for (ci, child) in children.iter().enumerate() {
                        stack.push((&child.obj, format!("{loc}.group[{ci}]")));
                    }
                }
                InlineObject::Image { .. }
                | InlineObject::Graphic { .. }
                | InlineObject::Shape { .. }
                | InlineObject::Field { .. }
                | InlineObject::FieldStart { .. }
                | InlineObject::FieldEnd
                | InlineObject::ControlEnd
                | InlineObject::NoteRef { .. }
                | InlineObject::BookmarkStart { .. }
                | InlineObject::BookmarkEnd { .. }
                | InlineObject::CommentStart { .. }
                | InlineObject::CommentEnd { .. }
                | InlineObject::PermStart { .. }
                | InlineObject::PermEnd { .. }
                | InlineObject::Equation { .. }
                | InlineObject::PositionalTab { .. }
                | InlineObject::Opaque { .. } => {}
            }
        }
    }

    let check_blocks = |blocks: &[Arc<Block>], scope: &str, bad: &mut Vec<String>| {
        let mut stack: Vec<(&Block, String)> = blocks.iter().enumerate().rev().map(|(i, b)| (&**b, format!("{scope}[{i}]"))).collect();
        while let Some((block, loc)) = stack.pop() {
            match block {
                Block::Para(p) => {
                    for (ri, r) in p.runs.iter().enumerate() {
                        check_char(&r.props, &format!("{loc}.runs[{ri}]"), limit, bad);
                    }
                    check_char(&p.mark, &format!("{loc}.mark"), limit, bad);
                    if let Some(ch) = p.props.fmt_change.as_deref() {
                        check_rev(ch.rev, &format!("{loc}.props.fmt_change"), bad);
                    }
                    if let Some(ch) = p.props.num_change.as_deref() {
                        check_rev(ch.rev, &format!("{loc}.props.num_change"), bad);
                    }
                    if let Some(ch) = p.section.as_deref().and_then(|s| s.fmt_change.as_deref()) {
                        check_rev(ch.rev, &format!("{loc}.section.fmt_change"), bad);
                    }
                    for (oi, o) in p.objects.iter().enumerate() {
                        check_object(o, &format!("{loc}.objects[{oi}]"), limit, bad);
                    }
                }
                Block::Table(t) => {
                    if let Some(ch) = t.props.fmt_change.as_deref() {
                        check_rev(ch.rev, &format!("{loc}.table.props.fmt_change"), bad);
                    }
                    check_control_wrap(&t.controls, &format!("{loc}.table"), limit, bad);
                    for (ri, row) in t.rows.iter().enumerate() {
                        if let Some(ch) = row.props.fmt_change.as_deref() {
                            check_rev(ch.rev, &format!("{loc}.row[{ri}].props.fmt_change"), bad);
                        }
                        if let Some(ch) = row.props.exceptions.as_deref().and_then(|e| e.fmt_change.as_deref()) {
                            check_rev(ch.rev, &format!("{loc}.row[{ri}].exceptions.fmt_change"), bad);
                        }
                        check_control_wrap(&row.controls, &format!("{loc}.row[{ri}]"), limit, bad);
                        for (ci, cell) in row.cells.iter().enumerate() {
                            if let Some(ch) = cell.props.fmt_change.as_deref() {
                                check_rev(ch.rev, &format!("{loc}.row[{ri}].cell[{ci}].props.fmt_change"), bad);
                            }
                            check_control_wrap(&cell.controls, &format!("{loc}.row[{ri}].cell[{ci}]"), limit, bad);
                            for (bi, cb) in cell.blocks.iter().enumerate().rev() {
                                stack.push((&**cb, format!("{loc}.row[{ri}].cell[{ci}].blocks[{bi}]")));
                            }
                        }
                    }
                }
            }
        }
    };

    check_blocks(&doc.body, "body", &mut bad);
    for (id, part) in &doc.parts {
        check_blocks(&part.blocks, &format!("part({id})"), &mut bad);
    }
    for (name, seps) in [("footnote_separators", &doc.footnote_separators), ("endnote_separators", &doc.endnote_separators)] {
        for (slot, blocks) in [
            ("separator", &seps.separator),
            ("continuation_separator", &seps.continuation_separator),
            ("continuation_notice", &seps.continuation_notice),
        ] {
            if let Some(bl) = blocks {
                check_blocks(bl, &format!("{name}.{slot}"), &mut bad);
            }
        }
    }
    for (gi, bb) in doc.glossary.iter().enumerate() {
        check_blocks(&bb.blocks, &format!("glossary[{gi}]"), &mut bad);
    }
    if let Some(ch) = doc.last_section.fmt_change.as_deref() {
        check_rev(ch.rev, "last_section.fmt_change", &mut bad);
    }
    for abs in &doc.numbering.abstracts {
        for (li, lvl) in abs.levels.iter().enumerate() {
            check_char(&lvl.chr, &format!("numbering.abstract({}).level[{li}].chr", abs.id), limit, &mut bad);
        }
    }
    for num in &doc.numbering.nums {
        for (lvl_idx, lvl) in &num.level_overrides {
            check_char(&lvl.chr, &format!("numbering.num({}).override[{lvl_idx}].chr", num.id), limit, &mut bad);
        }
    }
    for st in &doc.styles.styles {
        if let Some(ch) = st.para_change.as_deref() {
            check_rev(ch.rev, &format!("style({}).para_change", st.id), &mut bad);
        }
        if let Some(ch) = st.chr_change.as_deref() {
            check_rev(ch.rev, &format!("style({}).chr_change", st.id), &mut bad);
        }
        if let Some(ch) = st.para.fmt_change.as_deref() {
            check_rev(ch.rev, &format!("style({}).para.fmt_change", st.id), &mut bad);
        }
        if let Some(ch) = st.para.num_change.as_deref() {
            check_rev(ch.rev, &format!("style({}).para.num_change", st.id), &mut bad);
        }
        check_char(&st.chr, &format!("style({}).chr", st.id), limit, &mut bad);
        if let Some(tbl) = &st.table {
            for (slot, chr) in [
                ("header_chr", &tbl.header_chr),
                ("band_chr", &tbl.band_chr),
                ("first_col_chr", &tbl.first_col_chr),
                ("total_chr", &tbl.total_chr),
                ("last_col_chr", &tbl.last_col_chr),
                ("col_band_chr", &tbl.col_band_chr),
            ] {
                check_char(chr, &format!("style({}).table.{slot}", st.id), limit, &mut bad);
            }
            for (part, fmt) in &tbl.regions {
                check_char(&fmt.chr, &format!("style({}).table.regions({part:?}).chr", st.id), limit, &mut bad);
            }
        }
    }
    if let Some(ch) = doc.styles.default_para.fmt_change.as_deref() {
        check_rev(ch.rev, "styles.default_para.fmt_change", &mut bad);
    }
    if let Some(ch) = doc.styles.default_para.num_change.as_deref() {
        check_rev(ch.rev, "styles.default_para.num_change", &mut bad);
    }
    check_char(&doc.styles.default_chr, "styles.default_chr", limit, &mut bad);
    bad
}

fn assert_all_revision_indices_valid(doc: &Document) {
    let bad = collect_dangling_revision_indices(doc);
    assert!(bad.is_empty(), "dangling revision indices in document (revisions.len()={}): {bad:?}", doc.revisions.len());
}

fn ruby_guide(bold: bool, rev_slots: (Option<u32>, Option<u32>, Option<u32>)) -> InlineObject {
    let (ins, del, fmt_rev) = rev_slots;
    InlineObject::Ruby {
        base: "漢字".into(),
        ruby: "かんじ".into(),
        align: RubyAlign::Center,
        size: 5.0,
        raise: 10.0,
        base_size: 10.0,
        lang: "ja-JP".into(),
        props: Box::new(CharProps {
            bold: bold.then_some(true),
            ins,
            del,
            fmt_change: fmt_rev.and_then(|r| PropChange::boxed(r, CharProps::default())),
            ..CharProps::default()
        }),
    }
}

fn ruby_para(obj: InlineObject) -> Paragraph {
    let mut p = Paragraph::new();
    p.insert_object(0, obj, &CharProps::default()).unwrap();
    p
}

fn source_revisions(count: usize) -> Vec<Revision> {
    (0..count).map(|_| Revision::new(RevisionKind::Format, "SourceAuthor", "2026-01-01T00:00:00Z")).collect()
}

fn save_temp_json(tag: &str, doc: &Document) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("wc-8049-{tag}-{}.wcraft.json", std::process::id()));
    crate::io::save_path(&path, doc).unwrap();
    path
}

#[test]
fn compare_equal_text_bounds_format_revision_lookup_work() {
    use super::super::compare::FMT_REVISION_VISITS;

    const PARAGRAPHS: u32 = 256;
    let mut revised = Document::from_text(&vec!["a"; PARAGRAPHS as usize].join("\n"));
    let mut original = revised.clone();
    for (rev, block) in (0..PARAGRAPHS).zip(&mut original.body) {
        original.revisions.push(Revision::new(RevisionKind::Insert, "SourceAuthor", "2026-01-01T00:00:00Z"));
        let Block::Para(para) = Arc::make_mut(block) else { panic!("expected paragraph") };
        para.runs[0].props.ins = Some(rev);
    }

    for (tag, edit) in [("fmt-lookup-unchanged", false), ("fmt-lookup-edit", true)] {
        if edit {
            let Block::Para(para) = Arc::make_mut(revised.body.last_mut().unwrap()) else { panic!("expected paragraph") };
            para.runs[0].props.bold = Some(true);
        }
        let path = save_temp_json(tag, &revised);
        let mut session = Session::new(original.clone());
        FMT_REVISION_VISITS.set(0);
        let result = session.run("review.compare", &json!({"path": path, "formatting": true, "author": "CompareAuthor"}));
        let _ = std::fs::remove_file(path);
        assert_eq!(result.unwrap()["changes"], usize::from(edit), "{tag}");
        // At most one pass over the source history plus Compare's Insert and Delete entries.
        let visits = FMT_REVISION_VISITS.get();
        assert!(visits <= original.revisions.len() + 2, "{tag}: visited {visits} revision entries");
        assert_eq!(session.doc.revisions.iter().filter(|r| r.kind == RevisionKind::Format).count(), usize::from(edit), "{tag}");
        if edit {
            let props = &session.doc.body.last().unwrap().as_para().unwrap().runs[0].props;
            assert_eq!(props.bold, Some(true));
            let change = props.fmt_change.as_ref().unwrap();
            assert_eq!(change.old.bold, None);
            let revision = &session.doc.revisions[change.rev as usize];
            assert_eq!(revision.kind, RevisionKind::Format);
            assert_eq!(revision.author, "CompareAuthor");
        }
    }
}

#[test]
fn revision_index_walker_catches_dangling_annotation_indices() {
    let mut doc = Document::from_text("Base");
    doc.revisions = source_revisions(2); // valid indices: 0, 1

    // 1. Dangling index inside InlineObject::Ruby props.
    let mut ruby_doc = doc.clone();
    ruby_doc.body.push(para_block(ruby_para(ruby_guide(true, (None, None, Some(4))))));
    let bad = collect_dangling_revision_indices(&ruby_doc);
    assert!(!bad.is_empty(), "walker must report dangling Ruby fmt_change index");

    // 2. Dangling index inside InlineObject::ControlStart run_props.
    let mut ctl_doc = doc.clone();
    let mut ctl = ContentControl::new(ControlKind::RichText);
    ctl.run_props = Some(CharProps { italic: Some(true), fmt_change: PropChange::boxed(4, CharProps::default()), ..CharProps::default() });
    let mut p = Paragraph::new();
    p.insert_object(0, InlineObject::ControlStart { control: Box::new(ctl.clone()) }, &CharProps::default()).unwrap();
    p.insert_object(p.len(), InlineObject::ControlEnd, &CharProps::default()).unwrap();
    ctl_doc.body.push(para_block(p));
    let bad = collect_dangling_revision_indices(&ctl_doc);
    assert!(!bad.is_empty(), "walker must report dangling ControlStart run_props index");

    // 3. Dangling index inside a Group child.
    let mut grp_doc = doc.clone();
    let mut gp = Paragraph::new();
    gp.insert_object(
        0,
        InlineObject::Group {
            w: 40.0,
            h: 20.0,
            float: Default::default(),
            ch_w: 40.0,
            ch_h: 20.0,
            children: vec![GroupChild { x: 0.0, y: 0.0, obj: ruby_guide(true, (Some(4), None, None)) }],
            canvas: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    grp_doc.body.push(para_block(gp));
    let bad = collect_dangling_revision_indices(&grp_doc);
    assert!(!bad.is_empty(), "walker must report dangling index inside Group child");

    // 4. Dangling index inside Table/Row/Cell ControlWrap run_props.
    let mut tbl_doc = doc.clone();
    let mut t = Table::new(1, 1, 100.0);
    t.controls = ControlWrap { open: vec![ctl], close: 1 };
    tbl_doc.body.push(Arc::new(Block::Table(t)));
    let bad = collect_dangling_revision_indices(&tbl_doc);
    assert!(!bad.is_empty(), "walker must report dangling index inside Table ControlWrap");

    // 5. Dangling index inside footnote/endnote separators.
    let mut sep_doc = doc.clone();
    sep_doc.footnote_separators.separator = Some(vec![para_block(Paragraph::with_text(
        "sep",
        CharProps { fmt_change: PropChange::boxed(4, CharProps::default()), ..CharProps::default() },
    ))]);
    assert!(!collect_dangling_revision_indices(&sep_doc).is_empty(), "walker must report dangling index in footnote separator");

    let mut end_sep_doc = doc.clone();
    end_sep_doc.endnote_separators.continuation_notice =
        Some(vec![para_block(Paragraph::with_text("cont", CharProps { ins: Some(4), ..CharProps::default() }))]);
    assert!(!collect_dangling_revision_indices(&end_sep_doc).is_empty(), "walker must report dangling index in endnote continuation notice");

    // 6. Dangling index inside numbering-level char props (abstract and per-num override).
    let mut abs_num_doc = doc.clone();
    let bad_lvl = Level { chr: CharProps { fmt_change: PropChange::boxed(4, CharProps::default()), ..CharProps::default() }, ..Level::default() };
    Arc::make_mut(&mut abs_num_doc.numbering).abstracts.push(AbstractNum { id: 99, levels: vec![bad_lvl.clone()], ..Default::default() });
    assert!(!collect_dangling_revision_indices(&abs_num_doc).is_empty(), "walker must report dangling index in abstract numbering level chr");

    let mut ovr_num_doc = doc.clone();
    Arc::make_mut(&mut ovr_num_doc.numbering).nums.push(Num {
        id: 99,
        abstract_id: 0,
        start_overrides: Vec::new(),
        level_overrides: vec![(0, bad_lvl)],
    });
    assert!(!collect_dangling_revision_indices(&ovr_num_doc).is_empty(), "walker must report dangling index in num level_override chr");

    // 7. Dangling index inside conditional table-style char props (named fields and regions map).
    let bad_chr = CharProps { fmt_change: PropChange::boxed(4, CharProps::default()), ..CharProps::default() };
    let mut tstyle_named_doc = doc.clone();
    Arc::make_mut(&mut tstyle_named_doc.styles).styles.push(Style {
        id: "BadTableNamed".into(),
        name: "BadTableNamed".into(),
        kind: StyleKind::Table,
        table: Some(TableStyleParts { header_chr: bad_chr.clone(), ..Default::default() }),
        ..Default::default()
    });
    assert!(!collect_dangling_revision_indices(&tstyle_named_doc).is_empty(), "walker must report dangling index in table style header_chr");

    let mut tstyle_region_doc = doc.clone();
    let mut parts = TableStyleParts::default();
    parts.regions.insert(TablePart::NwCell, PartFormat { chr: bad_chr, ..Default::default() });
    Arc::make_mut(&mut tstyle_region_doc.styles).styles.push(Style {
        id: "BadTableRegion".into(),
        name: "BadTableRegion".into(),
        kind: StyleKind::Table,
        table: Some(parts),
        ..Default::default()
    });
    assert!(!collect_dangling_revision_indices(&tstyle_region_doc).is_empty(), "walker must report dangling index in table style regions chr");
}

/// #8049 Manifestation 1: adding a paragraph whose Ruby annotation carries a valid source Format
/// record at revision index 4 must strip the source record while preserving bold formatting, so no
/// dangling revision index survives into the comparison output and Accept/Reject invariants hold.
#[test]
fn compare_strips_dangling_revision_records_from_added_ruby_guide() {
    let orig = Document::from_text("Intro.");
    let mut rev = Document::from_text("Intro.");
    rev.revisions = source_revisions(5); // valid indices 0..=4
    rev.body.push(para_block(ruby_para(ruby_guide(true, (Some(2), Some(3), Some(4))))));

    let rev_path = save_temp_json("m1-added-ruby", &rev);
    let mut s = Session::new(orig.clone());
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert_eq!(r["changes"], 1);
    assert_eq!(s.doc.revisions.len(), 2);
    assert_all_revision_indices_valid(&s.doc);

    let added = s.doc.body[1].as_para().unwrap();
    assert_eq!(added.objects.len(), 1);
    let InlineObject::Ruby { base, ruby, props, .. } = &added.objects[0] else {
        panic!("expected Ruby object, got {:?}", added.objects);
    };
    assert_eq!((base.as_str(), ruby.as_str()), ("漢字", "かんじ"));
    assert_eq!(props.bold, Some(true), "current Ruby annotation formatting is preserved");
    assert!(props.ins.is_none() && props.del.is_none() && props.fmt_change.is_none(), "source revision slots are cleared");

    // Accept All ≡ revised-resolved (current formatting kept, source revision history discarded).
    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&accepted.doc);
    assert_eq!(accepted.doc.body.len(), 2);
    assert_eq!(accepted.doc.body[0].as_para().unwrap().plain_text(), "Intro.");
    let acc_p = accepted.doc.body[1].as_para().unwrap();
    assert_eq!(acc_p.objects.len(), 1);
    let InlineObject::Ruby { props: acc_props, .. } = &acc_p.objects[0] else {
        panic!("expected Ruby after Accept All");
    };
    assert_eq!(acc_props.bold, Some(true));
    assert!(acc_props.ins.is_none() && acc_props.del.is_none() && acc_props.fmt_change.is_none());

    // Reject All ≡ original-resolved (inserted Ruby paragraph's content and object are removed).
    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&rejected.doc);
    assert_eq!(rejected.doc.body[0].as_para().unwrap().plain_text(), "Intro.");
    assert!(rejected.doc.body.iter().all(|b| b.as_para().is_some_and(|p| p.objects.is_empty())));
    assert_eq!(rejected.doc.plain_text(StoryRef::Body).trim_end_matches('\n'), orig.plain_text(StoryRef::Body));

    // Also verify middle-paragraph insertion collapses back to exact original block count on Reject All.
    let orig_mid = Document::from_text("Intro.\nOutro.");
    let mut rev_mid = Document::from_text("Intro.");
    rev_mid.revisions = source_revisions(5);
    rev_mid.body.push(para_block(ruby_para(ruby_guide(true, (None, None, Some(4))))));
    rev_mid.body.push(para_block(Paragraph::with_text("Outro.", CharProps::default())));
    let rev_mid_path = save_temp_json("m1-mid-ruby", &rev_mid);
    let mut s_mid = Session::new(orig_mid.clone());
    s_mid.run("review.compare", &json!({"path": rev_mid_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_mid_path);
    assert_all_revision_indices_valid(&s_mid.doc);

    let mut acc_mid = Session::new(s_mid.doc.clone());
    acc_mid.run("review.acceptAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&acc_mid.doc);
    assert_eq!(acc_mid.doc.body.len(), 3);
    assert_eq!(acc_mid.doc.body[1].as_para().unwrap().objects, vec![ruby_guide(true, (None, None, None))]);

    let mut rej_mid = Session::new(s_mid.doc.clone());
    rej_mid.run("review.rejectAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&rej_mid.doc);
    assert_eq!(rej_mid.doc.body.len(), 2);
    assert_eq!(rej_mid.doc.plain_text(StoryRef::Body), orig_mid.plain_text(StoryRef::Body));
}

/// #8049 Manifestation 2: an identical visible Ruby guide where only the revised (or only the
/// original) annotation carries a source revision record compares equal, reports zero changes,
/// preserves the Ruby object instead of flattening it via word_diff, and keeps valid indices.
#[test]
fn compare_ignores_source_annotation_revision_record_for_identical_ruby_guide() {
    // Direction 1: foreign record on revised side only.
    let mut orig = Document::new();
    orig.body = vec![para_block(ruby_para(ruby_guide(true, (None, None, None))))];

    let mut rev = Document::new();
    rev.revisions = source_revisions(5);
    rev.body = vec![para_block(ruby_para(ruby_guide(true, (None, None, Some(4)))))];

    let rev_path = save_temp_json("m2-same-ruby-rev", &rev);
    let mut s = Session::new(orig.clone());
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert_eq!(r["changes"], 0, "identical visible Ruby guide must compare equal");
    assert_all_revision_indices_valid(&s.doc);
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.objects.len(), 1, "Ruby object must not be flattened into plain base text");
    let InlineObject::Ruby { props, .. } = &p.objects[0] else {
        panic!("expected Ruby object, got {:?}", p.objects);
    };
    assert_eq!(props.bold, Some(true));
    assert!(props.fmt_change.is_none());

    // Accept All and Reject All both preserve the exact Ruby guide.
    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut check = Session::new(s.doc.clone());
        check.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&check.doc);
        let cp = check.doc.body[0].as_para().unwrap();
        assert_eq!(cp.objects.len(), 1, "{cmd}: Ruby object preserved");
        assert_eq!(cp.objects[0], ruby_guide(true, (None, None, None)));
    }

    // Direction 2: local valid record on original side only, clean revised side.
    let mut orig_with_rev = Document::new();
    orig_with_rev.revisions = source_revisions(1);
    orig_with_rev.body = vec![para_block(ruby_para(ruby_guide(true, (None, None, Some(0)))))];

    let mut rev_clean = Document::new();
    rev_clean.body = vec![para_block(ruby_para(ruby_guide(true, (None, None, None))))];

    let rev_clean_path = save_temp_json("m2-same-ruby-orig", &rev_clean);
    let mut s2 = Session::new(orig_with_rev);
    let r2 = s2.run("review.compare", &json!({"path": rev_clean_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_clean_path);

    assert_eq!(r2["changes"], 0, "original-only annotation revision record must not cause a spurious change");
    assert_all_revision_indices_valid(&s2.doc);
    assert_eq!(s2.doc.body[0].as_para().unwrap().objects.len(), 1);

    // Direction 3 (#8049 fix round 1 item 3): genuine visible difference on annotation (not bold ->
    // bold + foreign record) is detected as a change, never leaks the foreign revision index, AND
    // preserves the Ruby object with the right formatting at both Accept All and Reject All.
    let mut orig_plain_ruby = Document::new();
    orig_plain_ruby.body = vec![para_block(ruby_para(ruby_guide(false, (None, None, None))))];
    let rev_bold_path = save_temp_json("m2-diff-ruby", &rev);
    let mut s3 = Session::new(orig_plain_ruby);
    let r3 = s3.run("review.compare", &json!({"path": rev_bold_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_bold_path);

    assert!(r3["changes"].as_u64().unwrap() >= 1, "a real visible Ruby formatting difference still counts");
    assert_all_revision_indices_valid(&s3.doc);
    let cmp_p = s3.doc.body[0].as_para().unwrap();
    assert_eq!(cmp_p.objects.len(), 2, "compare keeps original (del) and revised (ins) Ruby objects");
    for obj in &cmp_p.objects {
        let InlineObject::Ruby { props, .. } = obj else {
            panic!("expected Ruby object in compare output, got {obj:?}");
        };
        assert!(props.ins.is_none() && props.del.is_none() && props.fmt_change.is_none(), "no foreign revision slots on Ruby");
    }

    let mut acc3 = Session::new(s3.doc.clone());
    acc3.run("review.acceptAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&acc3.doc);
    let acc3_p = acc3.doc.body[0].as_para().unwrap();
    assert_eq!(acc3_p.objects.len(), 1, "Accept All preserves the Ruby object");
    assert_eq!(acc3_p.objects[0], ruby_guide(true, (None, None, None)), "Accept All keeps bold Ruby guide");

    let mut rej3 = Session::new(s3.doc.clone());
    rej3.run("review.rejectAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&rej3.doc);
    let rej3_p = rej3.doc.body[0].as_para().unwrap();
    assert_eq!(rej3_p.objects.len(), 1, "Reject All preserves the Ruby object");
    assert_eq!(rej3_p.objects[0], ruby_guide(false, (None, None, None)), "Reject All restores non-bold Ruby guide");

    // Surrounding text + Ruby guide bold edit preserves surrounding text and Ruby object at both endpoints.
    let surrounded = |bold: bool, rev_slot: Option<u32>| {
        let mut p = Paragraph::with_text("前 ", CharProps::default());
        let at = p.len();
        p.insert_object(at, ruby_guide(bold, (None, None, rev_slot)), &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_text(at, " 後", &CharProps::default()).unwrap();
        p
    };
    let mut orig_sur = Document::new();
    orig_sur.body = vec![para_block(surrounded(false, None))];
    let mut rev_sur = Document::new();
    rev_sur.revisions = source_revisions(5);
    rev_sur.body = vec![para_block(surrounded(true, Some(4)))];
    let rev_sur_path = save_temp_json("m2-diff-ruby-surrounded", &rev_sur);
    let mut s4 = Session::new(orig_sur);
    let r4 = s4.run("review.compare", &json!({"path": rev_sur_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_sur_path);
    assert_eq!(r4["changes"], 1);
    assert_all_revision_indices_valid(&s4.doc);

    let mut acc4 = Session::new(s4.doc.clone());
    acc4.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc4.doc.body[0].as_para().unwrap().plain_text(), "前 漢字 後");
    assert_eq!(acc4.doc.body[0].as_para().unwrap().objects, vec![ruby_guide(true, (None, None, None))]);

    let mut rej4 = Session::new(s4.doc.clone());
    rej4.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej4.doc.body[0].as_para().unwrap().plain_text(), "前 漢字 後");
    assert_eq!(rej4.doc.body[0].as_para().unwrap().objects, vec![ruby_guide(false, (None, None, None))]);
}

/// #8049 generalized coverage: source revision slots inside ContentControl::run_props (both inline
/// ControlStart and Table/Row/Cell ControlWrap), Group-nested objects, TextBox parts, and adopted
/// / paired footnotes are all cleared while preserving current formatting and equality semantics.
#[test]
fn compare_strips_annotation_revisions_across_controls_groups_tables_textboxes_and_notes() {
    let make_ctl = |with_rev: bool| {
        let mut c = ContentControl::new(ControlKind::RichText);
        c.tag = "field".into();
        c.run_props = Some(CharProps {
            italic: Some(true),
            ins: with_rev.then_some(2),
            del: with_rev.then_some(3),
            fmt_change: if with_rev { PropChange::boxed(4, CharProps::default()) } else { None },
            ..CharProps::default()
        });
        c
    };
    let make_ctl_para = |text: &str, with_rev: bool| {
        let mut p = Paragraph::new();
        p.insert_object(0, InlineObject::ControlStart { control: Box::new(make_ctl(with_rev)) }, &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_text(at, text, &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_object(at, InlineObject::ControlEnd, &CharProps::default()).unwrap();
        p
    };

    // 1. Inline ControlStart: identical visible content compares equal (0 changes), and edited
    //    content (through word_diff / put) strips source revision slots while preserving italic.
    let mut orig = Document::new();
    orig.body = vec![para_block(make_ctl_para("Same", false)), para_block(make_ctl_para("Before", false))];

    let mut rev = Document::new();
    rev.revisions = source_revisions(5);
    rev.body = vec![para_block(make_ctl_para("Same", true)), para_block(make_ctl_para("After", true))];

    // 2. Added paragraph with a Group holding a Ruby with a foreign revision index.
    let mut grp_p = Paragraph::new();
    grp_p
        .insert_object(
            0,
            InlineObject::Group {
                w: 40.0,
                h: 20.0,
                float: Default::default(),
                ch_w: 40.0,
                ch_h: 20.0,
                children: vec![GroupChild { x: 0.0, y: 0.0, obj: ruby_guide(true, (None, None, Some(4))) }],
                canvas: None,
            },
            &CharProps::default(),
        )
        .unwrap();
    rev.body.push(para_block(grp_p));

    // 3. Added Table with Table/Row/Cell ControlWrap run_props + cell Ruby carrying foreign rev 4.
    let mut tbl = Table::new(1, 1, 120.0);
    tbl.controls = ControlWrap { open: vec![make_ctl(true)], close: 1 };
    tbl.rows[0].controls = ControlWrap { open: vec![make_ctl(true)], close: 1 };
    tbl.rows[0].cells[0].controls = ControlWrap { open: vec![make_ctl(true)], close: 1 };
    tbl.rows[0].cells[0].blocks = vec![para_block(ruby_para(ruby_guide(true, (None, None, Some(4)))))];
    rev.body.push(Arc::new(Block::Table(tbl)));

    // 4. Added TextBox part containing a Ruby carrying foreign rev 4.
    let tb_id = rev.add_part(PartKind::TextBox, vec![para_block(ruby_para(ruby_guide(true, (None, None, Some(4)))))]);
    let mut tb_p = Paragraph::new();
    tb_p.insert_object(
        0,
        InlineObject::Shape {
            kind: ShapeKind::TextBox,
            w: 60.0,
            h: 30.0,
            fill: None,
            stroke: None,
            stroke_width: 1.0,
            float: Default::default(),
            story: Some(tb_id),
            freeform: None,
            effects: Default::default(),
            extra: Default::default(),
        },
        &CharProps::default(),
    )
    .unwrap();
    rev.body.push(para_block(tb_p));

    // 5. Footnote containing a Ruby carrying foreign rev 4 (newly inserted footnote).
    let fn_id = rev.add_part(PartKind::Footnote, vec![para_block(ruby_para(ruby_guide(true, (None, None, Some(4)))))]);
    let mut fn_anchor = Paragraph::with_text("Note", CharProps::default());
    let at = fn_anchor.len();
    fn_anchor
        .insert_object(
            at,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: fn_id, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    rev.body.push(para_block(fn_anchor));

    let rev_path = save_temp_json("generalized-all-carriers", &rev);
    let mut s = Session::new(orig);
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    // Paragraph 0 ("Same" inside ControlStart) must have matched with no changes, while the 5
    // modified/added blocks each produced changes.
    assert_eq!(r["changes"], 5, "identical ControlStart paragraph must not count as changed");
    assert_all_revision_indices_valid(&s.doc);

    // Check ControlStart on unchanged paragraph 0 kept italic and cleared revision slots.
    let p0 = s.doc.body[0].as_para().unwrap();
    let InlineObject::ControlStart { control: c0 } = &p0.objects[0] else {
        panic!("expected ControlStart on p0");
    };
    let rp0 = c0.run_props.as_ref().unwrap();
    assert_eq!(rp0.italic, Some(true));
    assert!(rp0.ins.is_none() && rp0.del.is_none() && rp0.fmt_change.is_none());

    // Check ControlStart on word_diff'd paragraph 1 kept italic and cleared revision slots.
    let p1 = s.doc.body[1].as_para().unwrap();
    let InlineObject::ControlStart { control: c1 } = &p1.objects[0] else {
        panic!("expected ControlStart on p1");
    };
    let rp1 = c1.run_props.as_ref().unwrap();
    assert_eq!(rp1.italic, Some(true));
    assert!(rp1.ins.is_none() && rp1.del.is_none() && rp1.fmt_change.is_none());

    // Check Group child Ruby kept bold and cleared revision slots.
    let p2 = s.doc.body[2].as_para().unwrap();
    let InlineObject::Group { children, .. } = &p2.objects[0] else {
        panic!("expected Group on p2");
    };
    let InlineObject::Ruby { props: grp_ruby_props, .. } = &children[0].obj else {
        panic!("expected Ruby child in Group");
    };
    assert_eq!(grp_ruby_props.bold, Some(true));
    assert!(grp_ruby_props.fmt_change.is_none());

    // Check Table/Row/Cell controls and cell Ruby kept formatting and cleared revision slots.
    let Block::Table(out_tbl) = &*s.doc.body[3] else {
        panic!("expected Table on body[3]");
    };
    for wrap in [&out_tbl.controls, &out_tbl.rows[0].controls, &out_tbl.rows[0].cells[0].controls] {
        let rp = wrap.open[0].run_props.as_ref().unwrap();
        assert_eq!(rp.italic, Some(true));
        assert!(rp.ins.is_none() && rp.del.is_none() && rp.fmt_change.is_none());
    }
    let cell_p = out_tbl.rows[0].cells[0].blocks[0].as_para().unwrap();
    let InlineObject::Ruby { props: cell_ruby_props, .. } = &cell_p.objects[0] else {
        panic!("expected Ruby in table cell");
    };
    assert_eq!(cell_ruby_props.bold, Some(true));
    assert!(cell_ruby_props.fmt_change.is_none());

    // Check adopted TextBox and Footnote parts both kept bold and cleared revision slots.
    for kind in [PartKind::TextBox, PartKind::Footnote] {
        let part = s.doc.parts.values().find(|p| p.kind == kind).unwrap_or_else(|| panic!("missing adopted {kind:?}"));
        let pp = part.blocks[0].as_para().unwrap();
        let InlineObject::Ruby { props, .. } = &pp.objects[0] else {
            panic!("expected Ruby in adopted {kind:?}");
        };
        assert_eq!(props.bold, Some(true));
        assert!(props.fmt_change.is_none());
    }

    // Compare invariants on paragraph 0 & 1 ("Same" unchanged, "Before" -> "After" inside ControlStart).
    let mut accepted = Session::new(s.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&accepted.doc);
    assert_eq!(accepted.doc.body[0].as_para().unwrap().plain_text(), "Same");
    assert_eq!(accepted.doc.body[1].as_para().unwrap().plain_text(), "After");

    let mut rejected = Session::new(s.doc.clone());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&rejected.doc);
    assert_eq!(rejected.doc.body[0].as_para().unwrap().plain_text(), "Same");
    assert_eq!(rejected.doc.body[1].as_para().unwrap().plain_text(), "Before");
    assert_eq!(rejected.doc.plain_text(StoryRef::Body).trim_end_matches('\n'), "Same\nBefore");
}

/// Non-regression: pre-existing insertions, deletions, and format revisions on original runs
/// alongside Compare's own insertions, deletions, and format revisions remain intact and valid.
#[test]
fn compare_preexisting_revisions_elsewhere_remain_valid() {
    let mut orig = Session::new(Document::from_text("Keep bold word.\nOld line."));
    orig.run("select.text", &json!({"text": "bold"})).unwrap();
    orig.run("review.trackChanges", &json!({"value": true})).unwrap();
    orig.run("format.bold", &json!({})).unwrap();

    let mut rev = Session::new(Document::from_text("Keep bold word.\nNew line."));
    rev.run("select.text", &json!({"text": "bold"})).unwrap();
    rev.run("format.bold", &json!({})).unwrap();
    rev.run("select.text", &json!({"text": "word"})).unwrap();
    rev.run("format.italic", &json!({})).unwrap();
    let rev_path = save_temp_json("preexisting-revs", &rev.doc);

    let r = orig.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap() >= 2);
    assert_all_revision_indices_valid(&orig.doc);

    let mut acc = Session::new(orig.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&acc.doc);
    assert_eq!(acc.doc.plain_text(StoryRef::Body), "Keep bold word.\nNew line.");
    let acc_p0 = acc.doc.body[0].as_para().unwrap();
    assert_eq!(acc_p0.props_of_char("Keep ".len()).bold, Some(true));
    assert_eq!(acc_p0.props_of_char("Keep bold ".len()).italic, Some(true));

    let mut rej = Session::new(orig.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&rej.doc);
    assert_eq!(rej.doc.plain_text(StoryRef::Body), "Keep bold word.\nOld line.");
    let rej_p0 = rej.doc.body[0].as_para().unwrap();
    assert_ne!(rej_p0.props_of_char("Keep bold ".len()).italic, Some(true));
}

fn build_minimal_docx(body_xml: &str) -> Vec<u8> {
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml">
  <w:body>{body_xml}<w:sectPr/></w:body>
</w:document>"#
    );
    let mut zw = craft_zip::Writer::new();
    for (name, xml) in [("[Content_Types].xml", content_types), ("_rels/.rels", rels), ("word/document.xml", doc_xml.as_str())] {
        zw.add(name, xml.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zw.finish().unwrap()
}

fn save_temp_docx(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("wc-8049-{tag}-{}.docx", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    path
}

fn export_document_xml(doc: &Document) -> String {
    let bytes = wordcraft_docx::write(doc).unwrap();
    let mut z = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap()
}

/// #8049 fix round 1 item 1: DOCX content controls carry `w:sdtPr/w:rPr` verbatim in `rpr_xml`
/// (and `w:sdtEndPr` in `end_pr_xml`). A source-only `w:rPrChange` inside `w:sdtPr/w:rPr` must not
/// cause a false diff, must not survive into the compare result, and must not reach DOCX export
/// after Accept All.
#[test]
fn compare_strips_docx_content_control_rpr_xml_revisions_and_export_stays_clean() {
    // 1. Two DOCX rich-text controls with identical text and bold run props; only revised carries
    //    `w:rPrChange` inside `w:sdtPr/w:rPr` (and pretty-printed whitespace).
    let orig_docx = build_minimal_docx(
        r#"<w:p><w:sdt>
            <w:sdtPr><w:tag w:val="f1"/><w:rPr><w:b/></w:rPr></w:sdtPr>
            <w:sdtContent><w:r><w:t>Hello</w:t></w:r></w:sdtContent>
        </w:sdt></w:p>"#,
    );
    let rev_docx = build_minimal_docx(
        r#"<w:p><w:sdt>
            <w:sdtPr>
              <w:tag w:val="f1"/>
              <w:rPr>
                <w:b/>
                <w:rPrChange w:id="9" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z">
                  <w:rPr><w:i/></w:rPr>
                </w:rPrChange>
              </w:rPr>
            </w:sdtPr>
            <w:sdtContent><w:r><w:t>Hello</w:t></w:r></w:sdtContent>
        </w:sdt></w:p>"#,
    );
    let orig_path = save_temp_docx("item1-orig", &orig_docx);
    let rev_path = save_temp_docx("item1-rev", &rev_docx);

    let mut s = Session::new(Document::new());
    let r = s.run("review.compare", &json!({"original": orig_path.to_string_lossy(), "path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&orig_path);
    let _ = std::fs::remove_file(&rev_path);

    assert_eq!(r["changes"], 0, "source-only w:rPrChange inside w:sdtPr/w:rPr must compare equal");
    assert_all_revision_indices_valid(&s.doc);
    let p = s.doc.body[0].as_para().unwrap();
    let InlineObject::ControlStart { control } = &p.objects[0] else {
        panic!("expected ControlStart, got {:?}", p.objects);
    };
    assert_eq!(control.run_props.as_ref().and_then(|rp| rp.bold), Some(true));
    assert!(control.rpr_xml.contains("w:b"), "bold formatting stays in rpr_xml: {}", control.rpr_xml);
    assert!(!control.rpr_xml.contains("rPrChange"), "w:rPrChange stripped from rpr_xml: {}", control.rpr_xml);
    assert!(!control.rpr_xml.contains("SourceAuthor"), "source author stripped from rpr_xml");

    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut ep = Session::new(s.doc.clone());
        ep.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&ep.doc);
        let xml = export_document_xml(&ep.doc);
        assert!(xml.contains("<w:b"), "{cmd}: exported DOCX preserves control bold");
        assert!(!xml.contains("rPrChange"), "{cmd}: exported DOCX must not carry source w:rPrChange");
        assert!(!xml.contains("SourceAuthor"), "{cmd}: exported DOCX must not carry SourceAuthor");
    }

    // 2. Added DOCX paragraph carrying a rich-text control with `w:rPrChange` in both `w:rPr` and
    //    `w:sdtEndPr/w:rPr` must strip both on adoption while preserving bold formatting.
    let orig_add_docx = build_minimal_docx(r#"<w:p><w:r><w:t>Intro.</w:t></w:r></w:p>"#);
    let rev_add_docx = build_minimal_docx(
        r#"<w:p><w:r><w:t>Intro.</w:t></w:r></w:p>
        <w:p><w:sdt>
            <w:sdtPr><w:rPr><w:b/><w:rPrChange w:id="3" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr></w:sdtPr>
            <w:sdtEndPr><w:rPr><w:rPrChange w:id="4" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"><w:rPr><w:u w:val="single"/></w:rPr></w:rPrChange></w:rPr></w:sdtEndPr>
            <w:sdtContent><w:r><w:t>Added</w:t></w:r></w:sdtContent>
        </w:sdt></w:p>"#,
    );
    let orig_add_path = save_temp_docx("item1-add-orig", &orig_add_docx);
    let rev_add_path = save_temp_docx("item1-add-rev", &rev_add_docx);

    let mut s_add = Session::new(Document::new());
    let r_add = s_add.run("review.compare", &json!({"original": orig_add_path.to_string_lossy(), "path": rev_add_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&orig_add_path);
    let _ = std::fs::remove_file(&rev_add_path);

    assert_eq!(r_add["changes"], 1);
    assert_all_revision_indices_valid(&s_add.doc);
    let mut acc_add = Session::new(s_add.doc.clone());
    acc_add.run("review.acceptAll", &json!({})).unwrap();
    let exported = export_document_xml(&acc_add.doc);
    assert!(exported.contains("<w:b"), "added control keeps bold in exported DOCX");
    assert!(!exported.contains("rPrChange"), "added control must not export source w:rPrChange");
    assert!(!exported.contains("SourceAuthor"), "added control must not export SourceAuthor");
    assert!(!exported.contains("sdtEndPr"), "emptied w:sdtEndPr wrapper is dropped");

    // 3. Revision-only `w:rPr` on revised DOCX control vs absent `w:rPr` on original DOCX control
    //    must compare equal and clear both `rpr_xml` and `run_props`.
    let orig_empty_docx = build_minimal_docx(
        r#"<w:p><w:sdt><w:sdtPr><w:tag w:val="e1"/></w:sdtPr><w:sdtContent><w:r><w:t>Plain</w:t></w:r></w:sdtContent></w:sdt></w:p>"#,
    );
    let rev_empty_docx = build_minimal_docx(
        r#"<w:p><w:sdt>
            <w:sdtPr><w:tag w:val="e1"/><w:rPr><w:rPrChange w:id="5" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"><w:rPr><w:b/></w:rPr></w:rPrChange></w:rPr></w:sdtPr>
            <w:sdtContent><w:r><w:t>Plain</w:t></w:r></w:sdtContent>
        </w:sdt></w:p>"#,
    );
    let orig_e_path = save_temp_docx("item1-empty-orig", &orig_empty_docx);
    let rev_e_path = save_temp_docx("item1-empty-rev", &rev_empty_docx);

    let mut s_e = Session::new(Document::new());
    let r_e = s_e.run("review.compare", &json!({"original": orig_e_path.to_string_lossy(), "path": rev_e_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&orig_e_path);
    let _ = std::fs::remove_file(&rev_e_path);

    assert_eq!(r_e["changes"], 0, "revision-only w:rPr must compare equal to absent w:rPr");
    let InlineObject::ControlStart { control: ce } = &s_e.doc.body[0].as_para().unwrap().objects[0] else {
        panic!("expected ControlStart");
    };
    assert!(ce.rpr_xml.is_empty(), "emptied rpr_xml cleared");
    assert!(ce.run_props.is_none(), "emptied run_props cleared to None");
    let exported_e = export_document_xml(&s_e.doc);
    assert!(!exported_e.contains("rPrChange") && !exported_e.contains("SourceAuthor"));
}

/// #8049 fix round 1 item 2: revised body blocks, adopted VML text-box stories, DOCX tables with
/// tracked row property changes, and section-break paragraphs must strip ALL source revision
/// records on adoption (preventing both out-of-range dangling indices AND silent in-range aliasing
/// of Compare's own Ins/Del entries) while preserving current formatting.
#[test]
fn compare_strips_ordinary_revision_records_on_body_textbox_table_and_section_adoption() {
    let five_tracked_runs_xml = r#"
        <w:r><w:rPr><w:b/><w:rPrChange w:id="0" w:author="A0" w:date="2026-01-01T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr><w:t xml:space="preserve">One </w:t></w:r>
        <w:r><w:rPr><w:i/><w:rPrChange w:id="1" w:author="A1" w:date="2026-01-02T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr><w:t xml:space="preserve">Two </w:t></w:r>
        <w:r><w:rPr><w:u w:val="single"/><w:rPrChange w:id="2" w:author="A2" w:date="2026-01-03T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr><w:t xml:space="preserve">Three </w:t></w:r>
        <w:r><w:rPr><w:strike/><w:rPrChange w:id="3" w:author="A3" w:date="2026-01-04T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr><w:t xml:space="preserve">Four </w:t></w:r>
        <w:r><w:rPr><w:caps/><w:rPrChange w:id="4" w:author="A4" w:date="2026-01-05T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr><w:t>Five</w:t></w:r>
    "#;

    // 1. Added DOCX body paragraph with 5 ordinary run fmtChanges (indices 0..=4).
    let orig_body = build_minimal_docx(r#"<w:p><w:r><w:t>Intro.</w:t></w:r></w:p>"#);
    let rev_body = build_minimal_docx(&format!(r#"<w:p><w:r><w:t>Intro.</w:t></w:r></w:p><w:p>{five_tracked_runs_xml}</w:p>"#));
    let orig_p = save_temp_docx("item2-body-orig", &orig_body);
    let rev_p = save_temp_docx("item2-body-rev", &rev_body);

    let mut s = Session::new(Document::new());
    let r = s.run("review.compare", &json!({"original": orig_p.to_string_lossy(), "path": rev_p.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&orig_p);
    let _ = std::fs::remove_file(&rev_p);

    assert_eq!(r["changes"], 1);
    assert_eq!(s.doc.revisions.len(), 2, "only Compare's Insert and Delete entries exist");
    assert_all_revision_indices_valid(&s.doc);
    let added = s.doc.body[1].as_para().unwrap();
    assert!(added.runs.iter().all(|run| run.props.fmt_change.is_none()), "no foreign fmt_change (including in-range 0..=1) may survive");
    assert!(added.runs.iter().all(|run| run.props.del.is_none() && run.props.ins == Some(0)));

    let mut acc = Session::new(s.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&acc.doc);
    let acc_p = acc.doc.body[1].as_para().unwrap();
    assert_eq!(acc_p.plain_text(), "One Two Three Four Five");
    assert_eq!(acc_p.props_of_char(0).bold, Some(true));
    assert_eq!(acc_p.props_of_char("One ".len()).italic, Some(true));
    assert_eq!(acc_p.props_of_char("One Two ".len()).underline, Some(Underline::Single));
    assert_eq!(acc_p.props_of_char("One Two Three ".len()).strike, Some(true));
    assert_eq!(acc_p.props_of_char("One Two Three Four ".len()).caps, Some(true));
    assert!(acc_p.runs.iter().all(|run| run.props.fmt_change.is_none() && run.props.ins.is_none() && run.props.del.is_none()));

    let mut rej = Session::new(s.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&rej.doc);
    assert_eq!(rej.doc.plain_text(StoryRef::Body).trim_end_matches('\n'), "Intro.");

    // 2. Added DOCX VML text box carrying 5 ordinary run fmtChanges inside its story.
    let rev_vml = build_minimal_docx(&format!(
        r#"<w:p><w:r><w:t>Intro.</w:t></w:r></w:p>
        <w:p><w:r><w:pict><v:shape style="width:120pt;height:40pt"><v:textbox><w:txbxContent>
            <w:p>{five_tracked_runs_xml}</w:p>
        </w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>"#
    ));
    let orig_vml_p = save_temp_docx("item2-vml-orig", &orig_body);
    let rev_vml_p = save_temp_docx("item2-vml-rev", &rev_vml);

    let mut s_vml = Session::new(Document::new());
    s_vml.run("review.compare", &json!({"original": orig_vml_p.to_string_lossy(), "path": rev_vml_p.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&orig_vml_p);
    let _ = std::fs::remove_file(&rev_vml_p);

    assert_eq!(s_vml.doc.revisions.len(), 2);
    assert_all_revision_indices_valid(&s_vml.doc);
    let tb_part = s_vml.doc.parts.values().find(|p| p.kind == PartKind::TextBox).expect("adopted VML text box part");
    let tb_para = tb_part.blocks[0].as_para().unwrap();
    assert_eq!(tb_para.plain_text(), "One Two Three Four Five");
    assert!(
        tb_para.runs.iter().all(|run| run.props.fmt_change.is_none() && run.props.ins.is_none() && run.props.del.is_none()),
        "adopted VML text-box runs must carry zero source revision slots (no dangling, no aliasing)"
    );
    assert_eq!(tb_para.props_of_char(0).bold, Some(true));
    assert_eq!(tb_para.props_of_char("One ".len()).italic, Some(true));

    // 3. DOCX table with 5 tracked row property changes (w:trPrChange) — both added and matched.
    let mut rows_xml = String::new();
    for i in 0..5 {
        rows_xml.push_str(&format!(
            r#"<w:tr>
                <w:trPr>
                    <w:cantSplit/>
                    <w:trPrChange w:id="{i}" w:author="RowAuthor{i}" w:date="2026-01-0{}T00:00:00Z"><w:trPr/></w:trPrChange>
                </w:trPr>
                <w:tc><w:p><w:r><w:t>R{i}</w:t></w:r></w:p></w:tc>
            </w:tr>"#,
            i + 1
        ));
    }
    let rev_tbl = build_minimal_docx(&format!(r#"<w:p><w:r><w:t>Intro.</w:t></w:r></w:p><w:tbl>{rows_xml}</w:tbl>"#));
    let orig_tbl_p = save_temp_docx("item2-tbl-orig", &orig_body);
    let rev_tbl_p = save_temp_docx("item2-tbl-rev", &rev_tbl);

    let mut s_tbl = Session::new(Document::new());
    s_tbl.run("review.compare", &json!({"original": orig_tbl_p.to_string_lossy(), "path": rev_tbl_p.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&orig_tbl_p);
    let _ = std::fs::remove_file(&rev_tbl_p);

    assert_eq!(s_tbl.doc.revisions.len(), 2);
    assert_all_revision_indices_valid(&s_tbl.doc);
    let Block::Table(out_tbl) = &*s_tbl.doc.body[1] else {
        panic!("expected added table");
    };
    assert_eq!(out_tbl.rows.len(), 5);
    assert!(out_tbl.rows.iter().all(|row| row.props.cant_split), "current row properties preserved");
    assert!(
        out_tbl.rows.iter().all(|row| row.props.fmt_change.is_none()),
        "all 5 source row fmt_changes stripped (no dangling 2..=4, no aliased 0..=1)"
    );

    // Same-text matched DOCX table carrying 5 tracked row property changes on revised side.
    let mut clean_rows_xml = String::new();
    for i in 0..5 {
        clean_rows_xml.push_str(&format!(r#"<w:tr><w:trPr><w:cantSplit/></w:trPr><w:tc><w:p><w:r><w:t>R{i}</w:t></w:r></w:p></w:tc></w:tr>"#));
    }
    let orig_same_tbl = build_minimal_docx(&format!(r#"<w:p><w:r><w:t>Intro.</w:t></w:r></w:p><w:tbl>{clean_rows_xml}</w:tbl>"#));
    let orig_st_p = save_temp_docx("item2-same-tbl-orig", &orig_same_tbl);
    let rev_st_p = save_temp_docx("item2-same-tbl-rev", &rev_tbl);
    let mut s_st = Session::new(Document::new());
    s_st.run("review.compare", &json!({"original": orig_st_p.to_string_lossy(), "path": rev_st_p.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&orig_st_p);
    let _ = std::fs::remove_file(&rev_st_p);
    assert_all_revision_indices_valid(&s_st.doc);
    let Block::Table(matched_tbl) = &*s_st.doc.body[1] else {
        panic!("expected matched table");
    };
    assert!(matched_tbl.rows.iter().all(|row| row.props.cant_split && row.props.fmt_change.is_none()));

    // 4. Native section-break paragraphs carrying `section.fmt_change` at both index 0 (in-range
    //    aliasing) and index 4 (out-of-range dangling).
    let orig_sec = Document::from_text("Intro.");
    let mut rev_sec = Document::from_text("Intro.");
    rev_sec.revisions = source_revisions(5);
    let mut p_sec_alias = Paragraph::with_text("Section A", CharProps::default());
    p_sec_alias.section =
        Some(Box::new(SectionProps { page_w: 792.0, fmt_change: PropChange::boxed(0, SectionProps::default()), ..SectionProps::default() }));
    let mut p_sec_dangle = Paragraph::with_text("Section B", CharProps::default());
    p_sec_dangle.section =
        Some(Box::new(SectionProps { page_w: 842.0, fmt_change: PropChange::boxed(4, SectionProps::default()), ..SectionProps::default() }));
    rev_sec.body.push(para_block(p_sec_alias));
    rev_sec.body.push(para_block(p_sec_dangle));

    let rev_sec_path = save_temp_json("item2-section-break", &rev_sec);
    let mut s_sec = Session::new(orig_sec);
    s_sec.run("review.compare", &json!({"path": rev_sec_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_sec_path);

    assert_eq!(s_sec.doc.revisions.len(), 2);
    assert_all_revision_indices_valid(&s_sec.doc);
    for (idx, expected_w) in [(1usize, 792.0f32), (2usize, 842.0f32)] {
        let sect = s_sec.doc.body[idx].as_para().unwrap().section.as_deref().expect("section break preserved");
        assert_eq!(sect.page_w, expected_w, "current section properties preserved");
        assert!(sect.fmt_change.is_none(), "source section.fmt_change stripped");
    }
}

/// #8049 fix round 1 item 4: stripping a source-only revision record from `ContentControl::run_props`
/// leaves an emptied property bag, which must be removed (`None`) / treated as absent so identical
/// visible controls compare equal with zero changes.
#[test]
fn compare_treats_control_run_props_emptied_by_stripping_as_absent() {
    let make_ctl = |run_props: Option<CharProps>| {
        let mut c = ContentControl::new(ControlKind::RichText);
        c.tag = "clean".into();
        c.run_props = run_props;
        c
    };
    let make_para = |run_props: Option<CharProps>| {
        let mut p = Paragraph::new();
        p.insert_object(0, InlineObject::ControlStart { control: Box::new(make_ctl(run_props)) }, &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_text(at, "Same text", &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_object(at, InlineObject::ControlEnd, &CharProps::default()).unwrap();
        p
    };

    // Direction 1: absent on original, revision-only bag on revised.
    let mut orig = Document::new();
    orig.body = vec![para_block(make_para(None))];

    let mut rev = Document::new();
    rev.revisions = source_revisions(5);
    rev.body = vec![para_block(make_para(Some(CharProps { fmt_change: PropChange::boxed(4, CharProps::default()), ..CharProps::default() })))];

    let rev_path = save_temp_json("item4-rev-empty-bag", &rev);
    let mut s = Session::new(orig.clone());
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert_eq!(r["changes"], 0, "control emptied by stripping must compare equal to absent run_props");
    assert_all_revision_indices_valid(&s.doc);
    let InlineObject::ControlStart { control } = &s.doc.body[0].as_para().unwrap().objects[0] else {
        panic!("expected ControlStart");
    };
    assert!(control.run_props.is_none(), "emptied run_props bag is removed");
    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut ep = Session::new(s.doc.clone());
        ep.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&ep.doc);
        let p = ep.doc.body[0].as_para().unwrap();
        assert_eq!(p.plain_text(), "Same text");
        let InlineObject::ControlStart { control } = &p.objects[0] else {
            panic!("{cmd}: expected ControlStart");
        };
        assert!(control.run_props.is_none());
    }

    // Direction 2: revision-only bag on original (valid index 0), absent on revised.
    let mut orig_rev = Document::new();
    orig_rev.revisions = source_revisions(1);
    orig_rev.body = vec![para_block(make_para(Some(CharProps { fmt_change: PropChange::boxed(0, CharProps::default()), ..CharProps::default() })))];
    let mut rev_none = Document::new();
    rev_none.body = vec![para_block(make_para(None))];

    let rev_none_path = save_temp_json("item4-orig-empty-bag", &rev_none);
    let mut s2 = Session::new(orig_rev);
    let r2 = s2.run("review.compare", &json!({"path": rev_none_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_none_path);
    assert_eq!(r2["changes"], 0, "original revision-only bag must compare equal to absent revised bag");
    assert_all_revision_indices_valid(&s2.doc);

    // Direction 3: Table ControlWrap absent vs revision-only bag compares equal and clears emptied bag.
    let mut orig_t = Table::new(1, 1, 100.0);
    orig_t.controls = ControlWrap { open: vec![make_ctl(None)], close: 1 };
    let mut rev_t = Table::new(1, 1, 100.0);
    rev_t.controls = ControlWrap {
        open: vec![make_ctl(Some(CharProps { fmt_change: PropChange::boxed(4, CharProps::default()), ..CharProps::default() }))],
        close: 1,
    };
    let mut orig_tdoc = Document::new();
    orig_tdoc.body = vec![Arc::new(Block::Table(orig_t)), para_block(Paragraph::with_text("End", CharProps::default()))];
    let mut rev_tdoc = Document::new();
    rev_tdoc.revisions = source_revisions(5);
    rev_tdoc.body = vec![Arc::new(Block::Table(rev_t)), para_block(Paragraph::with_text("End", CharProps::default()))];
    let rev_t_path = save_temp_json("item4-table-wrap-empty-bag", &rev_tdoc);
    let mut s3 = Session::new(orig_tdoc);
    let r3 = s3.run("review.compare", &json!({"path": rev_t_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_t_path);
    assert_eq!(r3["changes"], 0);
    assert_all_revision_indices_valid(&s3.doc);
    let Block::Table(out_t) = &*s3.doc.body[0] else {
        panic!("expected Table");
    };
    assert!(out_t.controls.open[0].run_props.is_none());

    // Direction 4 (CodeRabbit nitpick a17721525d488c872d0255c0): same-text table pair whose cell
    // images differ and whose original side carries a revision-only wrapper bag must pass
    // `same_control_wrap` (taking the cell-by-cell diff path instead of a `"tables"` fallback),
    // track the replaced image, and yield the revised image on Accept All (and original on Reject All).
    let base_png = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    let rev_png = vec![0x89, b'P', b'N', b'G', 5, 6, 7, 8];
    let make_media_table_doc = |bytes: Vec<u8>, run_props: Option<CharProps>, revs: usize| -> Document {
        let mut d = Document::new();
        if revs > 0 {
            d.revisions = source_revisions(revs);
        }
        let k = d.add_media(bytes, "png");
        let mut p = Paragraph::with_text("Logo", CharProps::default());
        let at = p.len();
        p.insert_object(
            at,
            InlineObject::Image {
                media: k,
                w: 80.0,
                h: 40.0,
                alt: "logo".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        let mut t = Table::new(1, 1, 100.0);
        t.controls = ControlWrap { open: vec![make_ctl(run_props)], close: 1 };
        t.rows[0].cells[0].blocks = vec![para_block(p)];
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("End", CharProps::default()))];
        d
    };
    let orig_media_doc =
        make_media_table_doc(base_png.clone(), Some(CharProps { fmt_change: PropChange::boxed(0, CharProps::default()), ..CharProps::default() }), 1);
    let rev_media_doc = make_media_table_doc(rev_png.clone(), None, 0);
    let rev_media_path = save_temp_json("item4-table-wrap-media-diff", &rev_media_doc);
    let mut s4 = Session::new(orig_media_doc);
    let r4 = s4.run("review.compare", &json!({"path": rev_media_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_media_path);
    assert_eq!(r4["changes"], 1, "cell image replacement must be tracked cell-by-cell: {r4}");
    assert!(
        !r4["notHonoured"].as_array().is_some_and(|a| a.iter().any(|v| v == "tables")),
        "revision-only wrapper bag must not trigger a tables fallback: {r4}"
    );
    assert_all_revision_indices_valid(&s4.doc);
    let out_t4 = s4.doc.body[0].as_table().expect("expected Table");
    assert!(out_t4.controls.open[0].run_props.is_none());
    assert_eq!(out_t4.rows[0].cells[0].blocks[0].as_para().unwrap().objects.len(), 2, "cell tracks old (del) + new (ins) images");

    for (cmd, expected_bytes) in [("review.acceptAll", &rev_png), ("review.rejectAll", &base_png)] {
        let mut end = Session::new(s4.doc.clone());
        end.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&end.doc);
        let p_end = end.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap();
        assert_eq!(p_end.objects.len(), 1, "{cmd}: cell must hold one image");
        let InlineObject::Image { media, .. } = &p_end.objects[0] else {
            panic!("{cmd}: expected Image");
        };
        assert_eq!(end.doc.media.get(media).map(|b| &**b), Some(expected_bytes), "{cmd}: image bytes mismatch");
    }
}

/// #8049 fix round 2: `clean_control_xml` must match revision elements by WordprocessingML
/// namespace + local name, never by local name alone. Extension XML inside a native rich-text
/// control's `rpr_xml` or `end_pr_xml` whose local names collide with OOXML revision elements
/// (such as `<ext:ins>`, `<ext:del>`, or unnamespaced `<ins>`) must survive compare untouched in
/// output and at both endpoints, while genuine WordprocessingML revision elements are still pruned.
#[test]
fn compare_preserves_colliding_extension_xml_in_content_control_and_prunes_wml_revisions() {
    let make_doc = |rpr_xml: &str, end_pr_xml: &str| {
        let mut ctl = ContentControl::new(ControlKind::RichText);
        ctl.tag = "ext-probe".into();
        ctl.rpr_xml = rpr_xml.into();
        ctl.end_pr_xml = end_pr_xml.into();
        let mut p = Paragraph::new();
        p.insert_object(0, InlineObject::ControlStart { control: Box::new(ctl) }, &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_text(at, "Same body", &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_object(at, InlineObject::ControlEnd, &CharProps::default()).unwrap();
        let mut d = Document::new();
        d.body = vec![para_block(p)];
        d
    };

    // 1. A value change confined to `<ext:ins>` inside `rpr_xml` is tracked, never deleted, and
    //    both endpoints retain their respective extension values.
    let rpr_v1 = r#"<w:rPr xmlns:ext="urn:example:ext"><ext:ins>v1</ext:ins></w:rPr>"#;
    let rpr_v2 = r#"<w:rPr xmlns:ext="urn:example:ext"><ext:ins>v2</ext:ins></w:rPr>"#;
    let orig = make_doc(rpr_v1, "");
    let rev = make_doc(rpr_v2, "");
    let rev_path = save_temp_json("round2-ext-ins-rpr-change", &rev);
    let mut s = Session::new(orig);
    let r = s.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(r["changes"].as_u64().unwrap_or(0) > 0, "change confined to <ext:ins> value must be reported: {r}");
    assert_all_revision_indices_valid(&s.doc);
    let out_rprs: Vec<&str> = s.doc.body[0]
        .as_para()
        .unwrap()
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::ControlStart { control } => Some(control.rpr_xml.as_str()),
            _ => None,
        })
        .collect();
    assert!(out_rprs.contains(&rpr_v1), "compare output keeps original <ext:ins> value: {out_rprs:?}");
    assert!(out_rprs.contains(&rpr_v2), "compare output keeps revised <ext:ins> value: {out_rprs:?}");

    let mut rej = Session::new(s.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&rej.doc);
    let rej_p = rej.doc.body[0].as_para().unwrap();
    assert_eq!(rej_p.plain_text(), "Same body");
    let InlineObject::ControlStart { control: rej_ctl } = &rej_p.objects[0] else {
        panic!("rejectAll: expected ControlStart, got {:?}", rej_p.objects);
    };
    assert_eq!(rej_ctl.rpr_xml, rpr_v1, "rejectAll must preserve original <ext:ins> value");

    let mut acc = Session::new(s.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert_all_revision_indices_valid(&acc.doc);
    let acc_p = acc.doc.body[0].as_para().unwrap();
    assert_eq!(acc_p.plain_text(), "Same body");
    let InlineObject::ControlStart { control: acc_ctl } = &acc_p.objects[0] else {
        panic!("acceptAll: expected ControlStart, got {:?}", acc_p.objects);
    };
    assert_eq!(acc_ctl.rpr_xml, rpr_v2, "acceptAll must preserve revised <ext:ins> value");

    // 2. Same check for `<ext:ins>` inside `end_pr_xml`.
    let end_v1 = r#"<w:sdtEndPr xmlns:ext="urn:example:ext"><w:rPr><ext:ins>e1</ext:ins></w:rPr></w:sdtEndPr>"#;
    let end_v2 = r#"<w:sdtEndPr xmlns:ext="urn:example:ext"><w:rPr><ext:ins>e2</ext:ins></w:rPr></w:sdtEndPr>"#;
    let orig_end = make_doc("", end_v1);
    let rev_end = make_doc("", end_v2);
    let rev_end_path = save_temp_json("round2-ext-ins-endpr-change", &rev_end);
    let mut s_end = Session::new(orig_end);
    let r_end = s_end.run("review.compare", &json!({"path": rev_end_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_end_path);
    assert!(r_end["changes"].as_u64().unwrap_or(0) > 0, "change confined to end_pr_xml <ext:ins> must be reported");
    assert_all_revision_indices_valid(&s_end.doc);
    for (cmd, expected) in [("review.rejectAll", end_v1), ("review.acceptAll", end_v2)] {
        let mut ep = Session::new(s_end.doc.clone());
        ep.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&ep.doc);
        let InlineObject::ControlStart { control } = &ep.doc.body[0].as_para().unwrap().objects[0] else {
            panic!("{cmd}: expected ControlStart");
        };
        assert_eq!(control.end_pr_xml, expected, "{cmd}: end_pr_xml <ext:ins> must survive");
    }

    // 3. Guard against overcorrection: identical non-WML extensions (both `<ext:ins>` and
    //    unnamespaced `<ins>`) survive untouched in output and both endpoints while genuine
    //    WordprocessingML-namespaced revision elements with the same local names are pruned.
    let ext_rpr = r#"<w:rPr><ext:ins>keep-rpr</ext:ins><ins>plain</ins></w:rPr>"#;
    let ext_rpr_with_wml_revs = r#"<w:rPr><ext:ins>keep-rpr</ext:ins><ins>plain</ins><w:ins w:id="1" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"/><w:del w:id="2" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"/><w:moveFrom w:id="3" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"/><w:moveTo w:id="4" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"/><w:rPrChange w:id="5" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr>"#;
    let ext_end = r#"<w:sdtEndPr><w:rPr><ext:del>keep-end</ext:del></w:rPr></w:sdtEndPr>"#;
    let ext_end_with_wml_rev = r#"<w:sdtEndPr><w:rPr><ext:del>keep-end</ext:del><w:rPrChange w:id="6" w:author="SourceAuthor" w:date="2026-01-01T00:00:00Z"><w:rPr><w:b/></w:rPr></w:rPrChange></w:rPr></w:sdtEndPr>"#;

    let orig_mix = make_doc(ext_rpr, ext_end);
    let rev_mix = make_doc(ext_rpr_with_wml_revs, ext_end_with_wml_rev);
    let rev_mix_path = save_temp_json("round2-ext-plus-wml-rev", &rev_mix);
    let mut s_mix = Session::new(orig_mix);
    let r_mix = s_mix.run("review.compare", &json!({"path": rev_mix_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_mix_path);

    assert_eq!(r_mix["changes"], 0, "genuine WML revisions pruned while matching extensions compare equal");
    assert_all_revision_indices_valid(&s_mix.doc);
    let check_clean_and_preserved = |doc: &Document, label: &str| {
        let InlineObject::ControlStart { control } = &doc.body[0].as_para().unwrap().objects[0] else {
            panic!("{label}: expected ControlStart");
        };
        assert_eq!(control.rpr_xml, ext_rpr, "{label}: extensions preserved and WML revisions pruned in rpr_xml");
        assert_eq!(control.end_pr_xml, ext_end, "{label}: extensions preserved and WML revisions pruned in end_pr_xml");
        assert!(!control.rpr_xml.contains("SourceAuthor") && !control.end_pr_xml.contains("SourceAuthor"));
    };
    check_clean_and_preserved(&s_mix.doc, "output");
    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut ep = Session::new(s_mix.doc.clone());
        ep.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&ep.doc);
        check_clean_and_preserved(&ep.doc, cmd);
    }
}

fn ruby_with_text(base: &str, ruby: &str, bold: bool) -> InlineObject {
    InlineObject::Ruby {
        base: base.into(),
        ruby: ruby.into(),
        align: RubyAlign::Center,
        size: 5.0,
        raise: 10.0,
        base_size: 10.0,
        lang: "ja-JP".into(),
        props: Box::new(CharProps { bold: bold.then_some(true), ..CharProps::default() }),
    }
}

fn para_with_prefix_and_ruby(prefix: &str, obj: InlineObject) -> Paragraph {
    let mut p = Paragraph::with_text(prefix, CharProps::default());
    let at = p.len();
    p.insert_object(at, obj, &CharProps::default()).unwrap();
    p
}

fn compare_ruby_docs(tag: &str, orig_p: Paragraph, rev_p: Paragraph, extra_opts: Value) -> (Value, Document) {
    let mut orig = Document::new();
    orig.body = vec![para_block(orig_p)];
    let mut rev = Document::new();
    rev.body = vec![para_block(rev_p)];
    let rev_path = save_temp_json(tag, &rev);
    let mut params = extra_opts;
    params.as_object_mut().unwrap().insert("path".into(), json!(rev_path.to_string_lossy()));
    let mut s = Session::new(orig);
    let r = s.run("review.compare", &params).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    assert_all_revision_indices_valid(&s.doc);
    (r, s.doc)
}

/// #8049 fix round: Ruby base text follows `caseChanges` and `whiteSpace` in the `same_objects`
/// equality path while preserving the original un-normalized Ruby object in output and still
/// tracking real reading, property, and surviving base differences.
#[test]
fn compare_ruby_base_respects_case_and_whitespace_options_in_same_objects() {
    // 1. caseChanges=false: case-only Ruby base difference reports zero changes and keeps the
    //    original revised Ruby object un-normalized in both directions.
    for (tag, orig_base, rev_base) in [("ruby-case-off-upper-to-lower", "ABC", "abc"), ("ruby-case-off-lower-to-upper", "abc", "ABC")] {
        let (r, doc) = compare_ruby_docs(
            tag,
            ruby_para(ruby_with_text(orig_base, "read", false)),
            ruby_para(ruby_with_text(rev_base, "read", false)),
            json!({"caseChanges": false}),
        );
        assert_eq!(r["changes"], 0, "{tag}: case-only Ruby base diff must report zero changes");
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects, vec![ruby_with_text(rev_base, "read", false)], "{tag}: original revised Ruby preserved");
        assert!(p.runs.iter().all(|run| run.props.ins.is_none() && run.props.del.is_none()));
    }

    // 2. whiteSpace=false: repeated-space Ruby base difference reports zero changes and keeps the
    //    original revised Ruby object un-normalized in both directions.
    for (tag, orig_base, rev_base) in [("ruby-ws-off-collapse", "A  B", "A B"), ("ruby-ws-off-expand", "A B", "A  B")] {
        let (r, doc) = compare_ruby_docs(
            tag,
            ruby_para(ruby_with_text(orig_base, "read", false)),
            ruby_para(ruby_with_text(rev_base, "read", false)),
            json!({"whiteSpace": false}),
        );
        assert_eq!(r["changes"], 0, "{tag}: whitespace-only Ruby base diff must report zero changes");
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects, vec![ruby_with_text(rev_base, "read", false)], "{tag}: original revised Ruby preserved");
        assert!(p.runs.iter().all(|run| run.props.ins.is_none() && run.props.del.is_none()));
    }

    // 3. Controls: options ON still report case and whitespace differences.
    let (r_case_on, doc_case_on) = compare_ruby_docs(
        "ruby-case-on",
        ruby_para(ruby_with_text("ABC", "read", false)),
        ruby_para(ruby_with_text("abc", "read", false)),
        json!({"caseChanges": true}),
    );
    assert!(r_case_on["changes"].as_u64().unwrap_or(0) >= 1, "caseChanges=true must report Ruby base case change");
    assert_eq!(doc_case_on.body[0].as_para().unwrap().objects.len(), 2);

    let (r_ws_on, doc_ws_on) = compare_ruby_docs(
        "ruby-ws-on",
        ruby_para(ruby_with_text("A  B", "read", false)),
        ruby_para(ruby_with_text("A B", "read", false)),
        json!({"whiteSpace": true}),
    );
    assert!(r_ws_on["changes"].as_u64().unwrap_or(0) >= 1, "whiteSpace=true must report Ruby base whitespace change");
    assert_eq!(doc_ws_on.body[0].as_para().unwrap().objects.len(), 2);

    // 4. Controls: base differences that survive CompareOptions::key still report.
    let (r_base_case, doc_base_case) = compare_ruby_docs(
        "ruby-base-diff-case-off",
        ruby_para(ruby_with_text("ABC", "read", false)),
        ruby_para(ruby_with_text("ABD", "read", false)),
        json!({"caseChanges": false}),
    );
    assert!(r_base_case["changes"].as_u64().unwrap_or(0) >= 1, "ABC vs ABD must still report with caseChanges=false");
    assert_eq!(doc_base_case.body[0].as_para().unwrap().objects.len(), 2);

    let (r_base_ws, doc_base_ws) = compare_ruby_docs(
        "ruby-base-diff-ws-off",
        ruby_para(ruby_with_text("A B", "read", false)),
        ruby_para(ruby_with_text("AB", "read", false)),
        json!({"whiteSpace": false}),
    );
    assert!(r_base_ws["changes"].as_u64().unwrap_or(0) >= 1, "A B vs AB must still report with whiteSpace=false");
    assert_eq!(doc_base_ws.body[0].as_para().unwrap().objects.len(), 2);

    // 5. Controls: reading (rt) changes and annotation property changes still report in both modes.
    for (tag, orig_base, rev_base, opts) in
        [("ruby-rt-case-off", "ABC", "abc", json!({"caseChanges": false})), ("ruby-rt-ws-off", "A  B", "A B", json!({"whiteSpace": false}))]
    {
        let (r_rt, doc_rt) = compare_ruby_docs(
            tag,
            ruby_para(ruby_with_text(orig_base, "old", false)),
            ruby_para(ruby_with_text(rev_base, "new", false)),
            opts.clone(),
        );
        assert!(r_rt["changes"].as_u64().unwrap_or(0) >= 1, "{tag}: reading change must still report");
        assert_eq!(doc_rt.body[0].as_para().unwrap().objects.len(), 2);

        let (r_prop, doc_prop) = compare_ruby_docs(
            &format!("{tag}-prop"),
            ruby_para(ruby_with_text(orig_base, "read", false)),
            ruby_para(ruby_with_text(rev_base, "read", true)),
            opts,
        );
        assert!(r_prop["changes"].as_u64().unwrap_or(0) >= 1, "{tag}: annotation property change must still report");
        assert_eq!(doc_prop.body[0].as_para().unwrap().objects.len(), 2);
    }
}

/// #8049 fix round: Ruby base text follows `caseChanges` and `whiteSpace` in the `word_diff`
/// (`Tok::Obj` / `obj_key`) path when surrounding text forces token-level diffing, keeping the
/// original revised Ruby object untracked while still tracking real differences.
#[test]
fn compare_ruby_base_respects_case_and_whitespace_options_in_word_diff() {
    // 1. caseChanges=false inside word_diff: surrounding text diffs, Ruby matches as Op::Same with
    //    its original uppercase base preserved and no ins/del on the Ruby run.
    let (r_case, doc_case) = compare_ruby_docs(
        "ruby-wd-case-off",
        para_with_prefix_and_ruby("Before ", ruby_with_text("abc", "read", false)),
        para_with_prefix_and_ruby("After ", ruby_with_text("ABC", "read", false)),
        json!({"caseChanges": false}),
    );
    assert_eq!(r_case["changes"], 1);
    let p_case = doc_case.body[0].as_para().unwrap();
    assert_eq!(p_case.objects, vec![ruby_with_text("ABC", "read", false)], "word_diff must match Ruby and keep original base");
    let obj_off = p_case.text.find(wordcraft_doc::para::OBJ).unwrap();
    let obj_props = p_case.props_of_char(obj_off);
    assert!(obj_props.ins.is_none() && obj_props.del.is_none(), "matched Ruby object must not carry ins/del");

    // 2. whiteSpace=false inside word_diff: surrounding text diffs, Ruby matches as Op::Same with
    //    its original double-spaced base preserved and no ins/del on the Ruby run.
    let (r_ws, doc_ws) = compare_ruby_docs(
        "ruby-wd-ws-off",
        para_with_prefix_and_ruby("Before ", ruby_with_text("A B", "read", false)),
        para_with_prefix_and_ruby("After ", ruby_with_text("A  B", "read", false)),
        json!({"whiteSpace": false}),
    );
    assert_eq!(r_ws["changes"], 1);
    let p_ws = doc_ws.body[0].as_para().unwrap();
    assert_eq!(p_ws.objects, vec![ruby_with_text("A  B", "read", false)], "word_diff must match Ruby and keep original whitespace");
    let obj_off_ws = p_ws.text.find(wordcraft_doc::para::OBJ).unwrap();
    let obj_props_ws = p_ws.props_of_char(obj_off_ws);
    assert!(obj_props_ws.ins.is_none() && obj_props_ws.del.is_none(), "matched Ruby object must not carry ins/del");

    // 3. Controls in word_diff: caseChanges=true splits Ruby into del + ins, and reading changes
    //    still split Ruby into del + ins in both option-off modes.
    let (_, doc_case_on) = compare_ruby_docs(
        "ruby-wd-case-on",
        para_with_prefix_and_ruby("Before ", ruby_with_text("abc", "read", false)),
        para_with_prefix_and_ruby("After ", ruby_with_text("ABC", "read", false)),
        json!({"caseChanges": true}),
    );
    assert_eq!(doc_case_on.body[0].as_para().unwrap().objects.len(), 2, "caseChanges=true must diff Ruby in word_diff");

    for (tag, orig_base, rev_base, opts) in
        [("ruby-wd-rt-case-off", "ABC", "abc", json!({"caseChanges": false})), ("ruby-wd-rt-ws-off", "A  B", "A B", json!({"whiteSpace": false}))]
    {
        let (_, doc_rt) = compare_ruby_docs(
            tag,
            para_with_prefix_and_ruby("Before ", ruby_with_text(orig_base, "r1", false)),
            para_with_prefix_and_ruby("After ", ruby_with_text(rev_base, "r2", false)),
            opts,
        );
        assert_eq!(doc_rt.body[0].as_para().unwrap().objects.len(), 2, "{tag}: reading change must diff Ruby in word_diff");
    }
}

fn para_with_surrounding_text_and_ruby(prefix: &str, obj: InlineObject, suffix: &str) -> Paragraph {
    let mut p = Paragraph::with_text(prefix, CharProps::default());
    let at = p.len();
    p.insert_object(at, obj, &CharProps::default()).unwrap();
    if !suffix.is_empty() {
        let end = p.len();
        p.insert_text(end, suffix, &CharProps::default()).unwrap();
    }
    p
}

fn plain_text_after_review_cmd(doc: &Document, cmd: &str) -> String {
    let mut s = Session::new(doc.clone());
    s.run(cmd, &json!({})).unwrap();
    assert_all_revision_indices_valid(&s.doc);
    s.doc.body[0].as_para().unwrap().plain_text()
}

/// #8049 fix round 2: with `whiteSpace=false`, a leading or trailing space on a Ruby base that
/// separates the base from adjacent text is preserved in comparison keys so `word_diff` and
/// `same_objects` track the change and Reject restores the original word boundary.
#[test]
fn compare_ruby_boundary_space_preserved_when_separating_adjacent_text() {
    // 1. Thread 4734671437: leading space on Ruby base separating it from prefix text in word_diff.
    let (_, doc_lead) = compare_ruby_docs(
        "ruby-boundary-lead-wd",
        para_with_prefix_and_ruby("Before", ruby_with_text(" A", "read", false)),
        para_with_prefix_and_ruby("After", ruby_with_text("A", "read", false)),
        json!({"whiteSpace": false}),
    );
    assert_eq!(doc_lead.body[0].as_para().unwrap().objects.len(), 2, "leading boundary space change must be tracked");
    assert_eq!(plain_text_after_review_cmd(&doc_lead, "review.rejectAll"), "Before A", "Reject must restore 'Before A'");
    assert_eq!(plain_text_after_review_cmd(&doc_lead, "review.acceptAll"), "AfterA", "Accept must yield 'AfterA'");

    // 2. Symmetric trailing boundary space separating Ruby base from following text in word_diff.
    let (_, doc_trail) = compare_ruby_docs(
        "ruby-boundary-trail-wd",
        para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "Before"),
        para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), "After"),
        json!({"whiteSpace": false}),
    );
    assert_eq!(doc_trail.body[0].as_para().unwrap().objects.len(), 2, "trailing boundary space change must be tracked");
    assert_eq!(plain_text_after_review_cmd(&doc_trail, "review.rejectAll"), "A Before", "Reject must restore 'A Before'");
    assert_eq!(plain_text_after_review_cmd(&doc_trail, "review.acceptAll"), "AAfter", "Accept must yield 'AAfter'");

    // 3. same_objects path: moving a boundary space across the Ruby edge changes the Ruby key.
    let (r_moved, doc_moved) = compare_ruby_docs(
        "ruby-boundary-moved-same-obj",
        para_with_prefix_and_ruby("Before", ruby_with_text(" A", "read", false)),
        para_with_prefix_and_ruby("Before ", ruby_with_text("A", "read", false)),
        json!({"whiteSpace": false}),
    );
    assert!(r_moved["changes"].as_u64().unwrap_or(0) >= 1, "moving boundary space out of Ruby must register");
    assert_eq!(doc_moved.body[0].as_para().unwrap().objects.len(), 2, "Ruby with moved boundary space must diff");

    // 4. Whitespace-only Ruby base separating surrounding text tokens.
    let (_, doc_ws_only) = compare_ruby_docs(
        "ruby-boundary-ws-only",
        para_with_surrounding_text_and_ruby("Before", ruby_with_text(" ", "read", false), "After"),
        para_with_surrounding_text_and_ruby("Before", ruby_with_text("", "read", false), "After"),
        json!({"whiteSpace": false}),
    );
    assert_eq!(doc_ws_only.body[0].as_para().unwrap().objects.len(), 2, "whitespace-only separating Ruby must diff");
    assert_eq!(plain_text_after_review_cmd(&doc_ws_only, "review.rejectAll"), "Before After");
    assert_eq!(plain_text_after_review_cmd(&doc_ws_only, "review.acceptAll"), "BeforeAfter");

    // 5. Adjacent Ruby objects carrying boundary spaces between them.
    let mut orig_adj = Paragraph::new();
    orig_adj.insert_object(0, ruby_with_text("A ", "r1", false), &CharProps::default()).unwrap();
    let at_o = orig_adj.len();
    orig_adj.insert_object(at_o, ruby_with_text(" B", "r2", false), &CharProps::default()).unwrap();
    let mut rev_adj = Paragraph::new();
    rev_adj.insert_object(0, ruby_with_text("A", "r1", false), &CharProps::default()).unwrap();
    let at_r = rev_adj.len();
    rev_adj.insert_object(at_r, ruby_with_text("B", "r2", false), &CharProps::default()).unwrap();
    let (_, doc_adj) = compare_ruby_docs("ruby-boundary-adjacent", orig_adj, rev_adj, json!({"whiteSpace": false}));
    assert_eq!(plain_text_after_review_cmd(&doc_adj, "review.rejectAll"), "A  B");
    assert_eq!(plain_text_after_review_cmd(&doc_adj, "review.acceptAll"), "AB");
}

/// #8049 fix round 2: repeated boundary whitespace collapses to a single space, paragraph-edge
/// Ruby whitespace trims like `CompareOptions::key` on ordinary text, and real reading changes
/// still register alongside boundary whitespace.
#[test]
fn compare_ruby_boundary_whitespace_collapses_repeats_and_trims_paragraph_edges() {
    // 1. Repeated boundary whitespace collapses in same_objects (leading, trailing, and ws-only).
    for (tag, orig_p, rev_p, expected_base) in [
        (
            "ruby-boundary-repeat-lead",
            para_with_prefix_and_ruby("Before", ruby_with_text("  A", "read", false)),
            para_with_prefix_and_ruby("Before", ruby_with_text(" A", "read", false)),
            " A",
        ),
        (
            "ruby-boundary-repeat-trail",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A  ", "read", false), "After"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "After"),
            "A ",
        ),
        (
            "ruby-boundary-repeat-ws-only",
            para_with_surrounding_text_and_ruby("Before", ruby_with_text("  ", "read", false), "After"),
            para_with_surrounding_text_and_ruby("Before", ruby_with_text(" ", "read", false), "After"),
            " ",
        ),
    ] {
        let (r, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert_eq!(r["changes"], 0, "{tag}: repeated boundary whitespace must report zero changes");
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects, vec![ruby_with_text(expected_base, "read", false)]);
        assert!(p.runs.iter().all(|run| run.props.ins.is_none() && run.props.del.is_none()));
    }

    // 2. Repeated leading boundary whitespace collapses in word_diff while keeping the separator.
    let (r_wd_rep, doc_wd_rep) = compare_ruby_docs(
        "ruby-boundary-repeat-wd",
        para_with_prefix_and_ruby("Before", ruby_with_text("  A", "read", false)),
        para_with_prefix_and_ruby("After", ruby_with_text(" A", "read", false)),
        json!({"whiteSpace": false}),
    );
    assert_eq!(r_wd_rep["changes"], 1);
    let p_wd_rep = doc_wd_rep.body[0].as_para().unwrap();
    assert_eq!(p_wd_rep.objects, vec![ruby_with_text(" A", "read", false)], "repeated boundary space matches as Op::Same");
    let obj_off = p_wd_rep.text.find(wordcraft_doc::para::OBJ).unwrap();
    let obj_props = p_wd_rep.props_of_char(obj_off);
    assert!(obj_props.ins.is_none() && obj_props.del.is_none());
    assert_eq!(plain_text_after_review_cmd(&doc_wd_rep, "review.rejectAll"), "Before A");

    // 3. Paragraph-edge whitespace trims like CompareOptions::key on ordinary text (same_objects).
    for (tag, orig_base, rev_base) in [("ruby-edge-lead", " A", "A"), ("ruby-edge-trail", "A ", "A"), ("ruby-edge-ws-only", "  ", "")] {
        let (r, doc) = compare_ruby_docs(
            tag,
            ruby_para(ruby_with_text(orig_base, "read", false)),
            ruby_para(ruby_with_text(rev_base, "read", false)),
            json!({"whiteSpace": false}),
        );
        assert_eq!(r["changes"], 0, "{tag}: paragraph-edge Ruby whitespace must match ordinary text");
        assert_eq!(doc.body[0].as_para().unwrap().objects, vec![ruby_with_text(rev_base, "read", false)]);
    }

    // 4. Paragraph-edge whitespace trims in word_diff too when the opposite side has edits.
    for (tag, orig_p, rev_p) in [
        (
            "ruby-edge-lead-wd",
            para_with_surrounding_text_and_ruby("", ruby_with_text(" A", "read", false), " Before"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " After"),
        ),
        (
            "ruby-edge-trail-wd",
            para_with_prefix_and_ruby("Before ", ruby_with_text("A ", "read", false)),
            para_with_prefix_and_ruby("After ", ruby_with_text("A", "read", false)),
        ),
    ] {
        let (r, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert_eq!(r["changes"], 1);
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects, vec![ruby_with_text("A", "read", false)], "{tag}: paragraph-edge Ruby matches as Op::Same");
        let off = p.text.find(wordcraft_doc::para::OBJ).unwrap();
        let props = p.props_of_char(off);
        assert!(props.ins.is_none() && props.del.is_none(), "{tag}: matched Ruby must not carry ins/del");
    }

    // 5. Control: reading (rt) difference still registers when boundary whitespace collapses.
    let (_, doc_rt) = compare_ruby_docs(
        "ruby-boundary-rt-control",
        para_with_prefix_and_ruby("Before", ruby_with_text("  A", "r1", false)),
        para_with_prefix_and_ruby("After", ruby_with_text(" A", "r2", false)),
        json!({"whiteSpace": false}),
    );
    assert_eq!(doc_rt.body[0].as_para().unwrap().objects.len(), 2, "reading change must still diff Ruby");
}

/// #8049 fix round 3: with `whiteSpace=false`, a single separator space (or tab/Unicode space)
/// in plain text adjacent to an unchanged Ruby object is preserved in `word_diff` keys just like
/// a boundary space inside the Ruby base, so Accept/Reject restore both endpoints accurately.
#[test]
fn compare_ruby_text_side_separator_preserved_in_word_diff() {
    let r_a = || ruby_with_text("A", "read", false);
    let r_b = || ruby_with_text("B", "read2", false);
    let para_two_rubies = |mid: &str, tail: &str| {
        let mut p = Paragraph::new();
        p.insert_object(0, r_a(), &CharProps::default()).unwrap();
        let at = p.len();
        if !mid.is_empty() {
            p.insert_text(at, mid, &CharProps::default()).unwrap();
        }
        let at = p.len();
        p.insert_object(at, r_b(), &CharProps::default()).unwrap();
        let at = p.len();
        if !tail.is_empty() {
            p.insert_text(at, tail, &CharProps::default()).unwrap();
        }
        p
    };

    // 1. Thread 4741045354 exact case: separator in plain text before an unchanged Ruby object,
    //    plus an independent edit ("old" -> "new") forcing word_diff, in both directions and solo.
    for (tag, orig_p, rev_p, want_acc, want_rej) in [
        (
            "ruby-text-sep-before-1v0-wd",
            para_with_surrounding_text_and_ruby("Before ", r_a(), " old"),
            para_with_surrounding_text_and_ruby("Before", r_a(), " new"),
            "BeforeA new",
            "Before A old",
        ),
        (
            "ruby-text-sep-before-0v1-wd",
            para_with_surrounding_text_and_ruby("Before", r_a(), " old"),
            para_with_surrounding_text_and_ruby("Before ", r_a(), " new"),
            "Before A new",
            "BeforeA old",
        ),
        (
            "ruby-text-sep-before-1v0-solo",
            para_with_prefix_and_ruby("Before ", r_a()),
            para_with_prefix_and_ruby("Before", r_a()),
            "BeforeA",
            "Before A",
        ),
        (
            "ruby-text-sep-after-1v0-wd",
            para_with_surrounding_text_and_ruby("old ", r_a(), " After"),
            para_with_surrounding_text_and_ruby("new ", r_a(), "After"),
            "new AAfter",
            "old A After",
        ),
        (
            "ruby-text-sep-after-0v1-wd",
            para_with_surrounding_text_and_ruby("old ", r_a(), "After"),
            para_with_surrounding_text_and_ruby("new ", r_a(), " After"),
            "new A After",
            "old AAfter",
        ),
        (
            "ruby-text-sep-after-1v0-solo",
            para_with_surrounding_text_and_ruby("", r_a(), " After"),
            para_with_surrounding_text_and_ruby("", r_a(), "After"),
            "AAfter",
            "A After",
        ),
        (
            "ruby-text-sep-before-tab-wd",
            para_with_surrounding_text_and_ruby("Before\t", r_a(), " old"),
            para_with_surrounding_text_and_ruby("Before", r_a(), " new"),
            "BeforeA new",
            "Before\tA old",
        ),
        (
            "ruby-text-sep-after-tab-wd",
            para_with_surrounding_text_and_ruby("old ", r_a(), "\tAfter"),
            para_with_surrounding_text_and_ruby("new ", r_a(), "After"),
            "new AAfter",
            "old A\tAfter",
        ),
        (
            "ruby-text-sep-before-ideographic-wd",
            para_with_surrounding_text_and_ruby("Before\u{3000}", r_a(), " old"),
            para_with_surrounding_text_and_ruby("Before", r_a(), " new"),
            "BeforeA new",
            "Before\u{3000}A old",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects, vec![r_a()], "{tag}: unchanged Ruby object must stay untracked");
        let off = p.text.find(wordcraft_doc::para::OBJ).unwrap();
        let props = p.props_of_char(off);
        assert!(props.ins.is_none() && props.del.is_none(), "{tag}: unchanged Ruby must not carry ins/del");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // 2. Separator in plain text between two unchanged Ruby objects (space and tab).
    for (tag, mid, want_rej) in [("ruby-text-sep-between-space", " ", "A B old"), ("ruby-text-sep-between-tab", "\t", "A\tB old")] {
        let (_, doc) = compare_ruby_docs(tag, para_two_rubies(mid, " old"), para_two_rubies("", " new"), json!({"whiteSpace": false}));
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects.len(), 2, "{tag}: both Ruby objects must stay matched");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), "AB new", "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // 3. Moving a boundary separator between Ruby base and adjacent text preserves exact
    //    Accept and Reject endpoints in both directions without doubling or dropping the space.
    for (tag, orig_p, rev_p) in [
        (
            "ruby-sep-moved-base-to-text",
            para_with_prefix_and_ruby("Before", ruby_with_text(" A", "read", false)),
            para_with_prefix_and_ruby("Before ", r_a()),
        ),
        (
            "ruby-sep-moved-text-to-base",
            para_with_prefix_and_ruby("Before ", r_a()),
            para_with_prefix_and_ruby("Before", ruby_with_text(" A", "read", false)),
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert_eq!(doc.body[0].as_para().unwrap().objects.len(), 2, "{tag}: moved boundary space must diff Ruby");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), "Before A", "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), "Before A", "{tag}: Reject mismatch");
    }

    // 4. Character-level diff preserves the text-side separator next to an unchanged Ruby object.
    let (_, doc_char) = compare_ruby_docs(
        "ruby-text-sep-before-char-wd",
        para_with_surrounding_text_and_ruby("Before ", r_a(), " old"),
        para_with_surrounding_text_and_ruby("Before", r_a(), " new"),
        json!({"whiteSpace": false, "level": "character"}),
    );
    assert_eq!(doc_char.body[0].as_para().unwrap().objects, vec![r_a()]);
    assert_eq!(plain_text_after_review_cmd(&doc_char, "review.acceptAll"), "BeforeA new");
    assert_eq!(plain_text_after_review_cmd(&doc_char, "review.rejectAll"), "Before A old");

    // 5. Deleting or inserting a Ruby object next to spaced plain text does not double or drop
    //    the adjacent space at either endpoint.
    for (tag, orig_p, rev_p, want_acc, want_rej) in [
        (
            "ruby-deleted-adjacent-space",
            para_with_surrounding_text_and_ruby("Before ", r_a(), " old"),
            Paragraph::with_text("Before old", CharProps::default()),
            "Before old",
            "Before A old",
        ),
        (
            "ruby-inserted-adjacent-space",
            Paragraph::with_text("Before old", CharProps::default()),
            para_with_surrounding_text_and_ruby("Before ", r_a(), " old"),
            "Before A old",
            "Before old",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }
}

/// #8049 fix round 3: repeated spaces and equivalent whitespace kinds at a Ruby boundary collapse
/// symmetrically under `whiteSpace=false` whether owned by adjacent text or the Ruby base, while
/// `whiteSpace=true` still tracks exact whitespace and `caseChanges=false` remains symmetric.
#[test]
fn compare_ruby_text_side_repeated_spaces_collapse_and_options_match_base_ownership() {
    let r_a = || ruby_with_text("A", "read", false);
    let r_b = || ruby_with_text("B", "read2", false);
    let para_two_rubies = |mid: &str, tail: &str| {
        let mut p = Paragraph::new();
        p.insert_object(0, r_a(), &CharProps::default()).unwrap();
        let at = p.len();
        if !mid.is_empty() {
            p.insert_text(at, mid, &CharProps::default()).unwrap();
        }
        let at = p.len();
        p.insert_object(at, r_b(), &CharProps::default()).unwrap();
        let at = p.len();
        if !tail.is_empty() {
            p.insert_text(at, tail, &CharProps::default()).unwrap();
        }
        p
    };
    let tracked_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
            .collect()
    };

    // 1. Repeated spaces (and tab vs space) in adjacent text collapse in word_diff under
    //    whiteSpace=false with no spurious whitespace deletion, matching base-owned behaviour.
    for (tag, orig_p, rev_p, want_objs, want_tracked, want_acc, want_rej) in [
        (
            "ruby-text-before-repeat-wd",
            para_with_surrounding_text_and_ruby("Before  ", r_a(), " old"),
            para_with_surrounding_text_and_ruby("Before ", r_a(), " new"),
            1usize,
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
            "Before A new",
            "Before A old",
        ),
        (
            "ruby-text-after-repeat-wd",
            para_with_surrounding_text_and_ruby("old ", r_a(), "  After"),
            para_with_surrounding_text_and_ruby("new ", r_a(), " After"),
            1usize,
            vec![("old ".to_string(), false, true), ("new ".to_string(), true, false)],
            "new A After",
            "old A After",
        ),
        (
            "ruby-text-between-repeat-wd",
            para_two_rubies("  ", " old"),
            para_two_rubies(" ", " new"),
            2usize,
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
            "A B new",
            "A B old",
        ),
        (
            "ruby-text-before-tab-vs-space-wd",
            para_with_surrounding_text_and_ruby("Before\t", r_a(), " old"),
            para_with_surrounding_text_and_ruby("Before ", r_a(), " new"),
            1usize,
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
            "Before A new",
            "Before A old",
        ),
        (
            "ruby-text-after-tab-vs-space-wd",
            para_with_surrounding_text_and_ruby("old ", r_a(), "\tAfter"),
            para_with_surrounding_text_and_ruby("new ", r_a(), " After"),
            1usize,
            vec![("old ".to_string(), false, true), ("new ".to_string(), true, false)],
            "new A After",
            "old A After",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert_eq!(doc.body[0].as_para().unwrap().objects.len(), want_objs, "{tag}: Ruby object count mismatch");
        assert_eq!(tracked_runs(&doc), want_tracked, "{tag}: repeated/equivalent boundary whitespace must not produce spurious edits");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // 2. Character-level repeated spaces before Ruby also collapse under whiteSpace=false.
    let (_, doc_char_rep) = compare_ruby_docs(
        "ruby-text-before-repeat-char-wd",
        para_with_surrounding_text_and_ruby("Before  ", r_a(), " old"),
        para_with_surrounding_text_and_ruby("Before ", r_a(), " new"),
        json!({"whiteSpace": false, "level": "character"}),
    );
    assert_eq!(tracked_runs(&doc_char_rep), vec![("old".to_string(), false, true), ("new".to_string(), true, false)]);
    assert_eq!(plain_text_after_review_cmd(&doc_char_rep, "review.acceptAll"), "Before A new");
    assert_eq!(plain_text_after_review_cmd(&doc_char_rep, "review.rejectAll"), "Before A old");

    // 3. Repeated spaces in text before/after Ruby report zero changes in same_objects under
    //    whiteSpace=false, matching base-owned behaviour.
    for (tag, orig_p, rev_p) in [
        ("ruby-text-before-repeat-same", para_with_prefix_and_ruby("Before  ", r_a()), para_with_prefix_and_ruby("Before ", r_a())),
        (
            "ruby-text-after-repeat-same",
            para_with_surrounding_text_and_ruby("", r_a(), "  After"),
            para_with_surrounding_text_and_ruby("", r_a(), " After"),
        ),
    ] {
        let (r, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert_eq!(r["changes"], 0, "{tag}: repeated text-side boundary space must report zero changes");
        assert!(tracked_runs(&doc).is_empty(), "{tag}: must have no tracked runs");
    }

    // 4. Controls under whiteSpace=true: repeated text-side and base-side spaces still track
    //    exact differences and restore double spaces on Reject.
    for (tag, orig_p, rev_p, want_acc, want_rej) in [
        (
            "ruby-text-before-repeat-ws-true",
            para_with_surrounding_text_and_ruby("Before  ", r_a(), " old"),
            para_with_surrounding_text_and_ruby("Before ", r_a(), " new"),
            "Before A new",
            "Before  A old",
        ),
        (
            "ruby-text-after-repeat-ws-true",
            para_with_surrounding_text_and_ruby("old ", r_a(), "  After"),
            para_with_surrounding_text_and_ruby("new ", r_a(), " After"),
            "new A After",
            "old A  After",
        ),
        (
            "ruby-base-lead-repeat-ws-true",
            para_with_surrounding_text_and_ruby("Before", ruby_with_text("  A", "read", false), " old"),
            para_with_surrounding_text_and_ruby("Before", ruby_with_text(" A", "read", false), " new"),
            "Before A new",
            "Before  A old",
        ),
        (
            "ruby-base-trail-repeat-ws-true",
            para_with_surrounding_text_and_ruby("old ", ruby_with_text("A  ", "read", false), "After"),
            para_with_surrounding_text_and_ruby("new ", ruby_with_text("A ", "read", false), "After"),
            "new A After",
            "old A  After",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": true}));
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // 5. Case option ownership symmetry under caseChanges=false (text before, text after, base).
    for (tag, orig_p, rev_p, want_tracked) in [
        (
            "ruby-case-text-before-off",
            para_with_surrounding_text_and_ruby("Before ", r_a(), " old"),
            para_with_surrounding_text_and_ruby("before ", r_a(), " new"),
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
        ),
        (
            "ruby-case-text-after-off",
            para_with_surrounding_text_and_ruby("old ", r_a(), " After"),
            para_with_surrounding_text_and_ruby("new ", r_a(), " after"),
            vec![("old ".to_string(), false, true), ("new ".to_string(), true, false)],
        ),
        (
            "ruby-case-base-off",
            para_with_surrounding_text_and_ruby("old ", ruby_with_text("ABC", "read", false), ""),
            para_with_surrounding_text_and_ruby("new ", ruby_with_text("abc", "read", false), ""),
            vec![("old ".to_string(), false, true), ("new ".to_string(), true, false)],
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"caseChanges": false}));
        assert_eq!(doc.body[0].as_para().unwrap().objects.len(), 1, "{tag}: Ruby must stay matched");
        assert_eq!(tracked_runs(&doc), want_tracked, "{tag}: case-only diff must not track");
    }
}

/// #8049 CodeRabbit 4817797824: with `formatting: false`, Ruby guide formatting properties
/// (`props`, `align`, `size`, `raise`, `base_size`, `lang`) are excluded from the comparison key so
/// formatting-only differences do not emit a deleted+inserted Ruby guide, while the revised guide's
/// formatting is kept in output and base/reading edits are still tracked.
#[test]
fn compare_ruby_guide_formatting_honors_formatting_false() {
    // 1. Same-text paragraph, bold-only guide change with formatting=false: zero changes, revised bold kept.
    let (r_same, doc_same) = compare_ruby_docs(
        "ruby-fmt-false-same-bold",
        ruby_para(ruby_with_text("漢字", "かんじ", false)),
        ruby_para(ruby_with_text("漢字", "かんじ", true)),
        json!({"formatting": false}),
    );
    assert_eq!(r_same["changes"], 0, "formatting=false must ignore Ruby guide bold-only change: {r_same}");
    let p_same = doc_same.body[0].as_para().unwrap();
    assert_eq!(p_same.objects.len(), 1, "unchanged Ruby must not be split into del+ins");
    assert_eq!(p_same.objects[0], ruby_with_text("漢字", "かんじ", true), "revised guide formatting must be kept");

    // 2. Same-text paragraph, Ruby layout/presentation properties (align, size, raise, base_size, lang) with formatting=false.
    let orig_layout = InlineObject::Ruby {
        base: "漢字".into(),
        ruby: "かんじ".into(),
        align: RubyAlign::Center,
        size: 6.0,
        raise: 11.0,
        base_size: 11.0,
        lang: "ja-JP".into(),
        props: Box::new(CharProps::default()),
    };
    let rev_layout = InlineObject::Ruby {
        base: "漢字".into(),
        ruby: "かんじ".into(),
        align: RubyAlign::DistributeSpace,
        size: 8.0,
        raise: 13.0,
        base_size: 12.0,
        lang: "zh-CN".into(),
        props: Box::new(CharProps { bold: Some(true), ..CharProps::default() }),
    };
    let (r_layout, doc_layout) =
        compare_ruby_docs("ruby-fmt-false-layout", ruby_para(orig_layout), ruby_para(rev_layout.clone()), json!({"formatting": false}));
    assert_eq!(r_layout["changes"], 0, "formatting=false must ignore Ruby guide layout/lang/props changes: {r_layout}");
    let p_layout = doc_layout.body[0].as_para().unwrap();
    assert_eq!(p_layout.objects.len(), 1);
    assert_eq!(p_layout.objects[0], rev_layout, "revised guide presentation must be kept");

    // 3. word_diff path: surrounding text changed + guide bold changed with formatting=false.
    let (_, doc_wd) = compare_ruby_docs(
        "ruby-fmt-false-word-diff",
        para_with_surrounding_text_and_ruby("old ", ruby_with_text("漢字", "かんじ", false), ""),
        para_with_surrounding_text_and_ruby("new ", ruby_with_text("漢字", "かんじ", true), ""),
        json!({"formatting": false}),
    );
    let p_wd = doc_wd.body[0].as_para().unwrap();
    assert_eq!(p_wd.objects.len(), 1, "word_diff with formatting=false must keep Ruby matched as Op::Same");
    assert_eq!(p_wd.objects[0], ruby_with_text("漢字", "かんじ", true), "revised guide bold must be preserved");
    let wd_tracked: Vec<(String, bool, bool)> = p_wd
        .run_ranges()
        .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
        .map(|(rng, c)| (p_wd.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
        .collect();
    assert_eq!(wd_tracked, vec![("old ".to_string(), false, true), ("new ".to_string(), true, false)]);

    // 4. Controls with formatting=false: base and reading changes still track as del+ins.
    let (r_base, doc_base) = compare_ruby_docs(
        "ruby-fmt-false-base-diff",
        ruby_para(ruby_with_text("漢字", "かんじ", false)),
        ruby_para(ruby_with_text("文字", "かんじ", true)),
        json!({"formatting": false}),
    );
    assert!(r_base["changes"].as_u64().unwrap_or(0) >= 1, "base change must still report with formatting=false");
    assert_eq!(doc_base.body[0].as_para().unwrap().objects.len(), 2);

    let (r_rt, doc_rt) = compare_ruby_docs(
        "ruby-fmt-false-reading-diff",
        ruby_para(ruby_with_text("漢字", "かんじ", false)),
        ruby_para(ruby_with_text("漢字", "よみ", false)),
        json!({"formatting": false}),
    );
    assert!(r_rt["changes"].as_u64().unwrap_or(0) >= 1, "reading change must still report with formatting=false");
    assert_eq!(doc_rt.body[0].as_para().unwrap().objects.len(), 2);

    // 5. Control with formatting=true: guide bold change still reports.
    let (r_on, doc_on) = compare_ruby_docs(
        "ruby-fmt-true-bold",
        ruby_para(ruby_with_text("漢字", "かんじ", false)),
        ruby_para(ruby_with_text("漢字", "かんじ", true)),
        json!({"formatting": true}),
    );
    assert!(r_on["changes"].as_u64().unwrap_or(0) >= 1, "formatting=true must still report Ruby guide bold change");
    assert_eq!(doc_on.body[0].as_para().unwrap().objects.len(), 2);
}

/// #8049 CodeRabbit 4817797831: at character granularity, a matched Ruby object between edited
/// characters (`A` + Ruby(`BC`) + `D` vs `X` + same Ruby + `Y`) must remain an atomic `Op::Same`
/// anchor instead of being folded by `collapse_noise_matches` into a deletion + insertion, while
/// ordinary single-character interior matches still fold.
#[test]
fn compare_character_level_keeps_matched_ruby_out_of_noise_folding() {
    let ruby = ruby_with_text("BC", "bc", false);
    let (_, doc) = compare_ruby_docs(
        "ruby-char-noise-anchor",
        para_with_surrounding_text_and_ruby("A", ruby.clone(), "D"),
        para_with_surrounding_text_and_ruby("X", ruby.clone(), "Y"),
        json!({"level": "character"}),
    );
    let p = doc.body[0].as_para().unwrap();
    assert_eq!(p.objects, vec![ruby.clone()], "unchanged Ruby must stay one matched object, not del+ins");
    let obj_off = p.text.find(wordcraft_doc::para::OBJ).expect("Ruby marker present");
    let obj_props = p.props_of_char(obj_off);
    assert!(obj_props.ins.is_none() && obj_props.del.is_none(), "matched Ruby must have neither ins nor del: {obj_props:?}");
    let tracked: Vec<(String, bool, bool)> = p
        .run_ranges()
        .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
        .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
        .collect();
    assert_eq!(
        tracked,
        vec![("A".to_string(), false, true), ("X".to_string(), true, false), ("D".to_string(), false, true), ("Y".to_string(), true, false),]
    );
    assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), "XBCY");
    assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), "ABCD");

    // Control: ordinary single-character interior match still folds into one delete + one insert.
    let (_, doc_plain) = compare_ruby_docs(
        "plain-char-noise-fold-control",
        Paragraph::with_text("A0D", CharProps::default()),
        Paragraph::with_text("X0Y", CharProps::default()),
        json!({"level": "character"}),
    );
    let p_plain = doc_plain.body[0].as_para().unwrap();
    let plain_tracked: Vec<(String, bool, bool)> = p_plain
        .run_ranges()
        .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
        .map(|(rng, c)| (p_plain.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
        .collect();
    assert_eq!(plain_tracked, vec![("A0D".to_string(), false, true), ("X0Y".to_string(), true, false)]);
}

/// #8049 CodeRabbit 4817797835: splitting leading whitespace after a Ruby object under
/// `whiteSpace: false` must use the exact per-character source offsets from tokenization rather
/// than inferring offsets from `range.len() == text.len()`. Adjacent flattened fields whose
/// combined result length happens to match their two 3-byte markers (`"\t\t\t\tX"` + `"\t"` = 6
/// bytes), as well as mixed flattened + plain text (`"\t\t"` + `"X"`), must keep the run
/// formatting of the source element that actually produced `X`.
#[test]
fn compare_ruby_boundary_split_uses_source_offsets_for_flattened_fields() {
    let field = |result: &str| InlineObject::Field {
        instr: "MERGEFIELD probe".into(),
        result: result.into(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let plain = CharProps::default();
    let ruby = ruby_with_text("漢", "かん", false);

    // 1. Equal-byte-length coincidence: two 3-byte field markers (6 bytes) produce "\t\t\t\tX" + "\t"
    //    (6 bytes). The first field is bold and owns 'X'; the second field is not bold.
    let make_equal_len = |prefix: &str| {
        let mut p = Paragraph::with_text(prefix, plain.clone());
        let at = p.len();
        p.insert_object(at, ruby.clone(), &plain).unwrap();
        let at = p.len();
        p.insert_object(at, field("\t\t\t\tX"), &bold).unwrap();
        let at = p.len();
        p.insert_object(at, field("\t"), &plain).unwrap();
        p
    };
    let (_, doc_eq) = compare_ruby_docs("ruby-split-equal-len-fields", make_equal_len("old "), make_equal_len("new "), json!({"whiteSpace": false}));
    let p_eq = doc_eq.body[0].as_para().unwrap();
    let x_off = p_eq.text.find('X').expect("'X' must appear in output");
    assert_eq!(p_eq.props_of_char(x_off).bold, Some(true), "'X' produced by the first bold field must keep bold after Ruby boundary split");

    // 2. Deleted side preserves the bold field's formatting on 'X' so Reject All restores bold.
    let mut rev_y = Paragraph::new();
    rev_y.insert_object(0, ruby.clone(), &plain).unwrap();
    let at = rev_y.len();
    rev_y.insert_text(at, " Y", &plain).unwrap();
    let (_, doc_del) = compare_ruby_docs("ruby-split-deleted-bold-field", make_equal_len(""), rev_y, json!({"whiteSpace": false}));
    let p_del = doc_del.body[0].as_para().unwrap();
    let x_del_off = p_del.text.find('X').expect("deleted 'X' must appear in output");
    assert_eq!(p_del.props_of_char(x_del_off).bold, Some(true), "deleted 'X' must keep bold for Reject All");
    let mut rej_s = Session::new(doc_del);
    rej_s.run("review.rejectAll", &json!({})).unwrap();
    let rej_p = rej_s.doc.body[0].as_para().unwrap();
    let x_rej_off = rej_p.text.find('X').expect("'X' restored by Reject All");
    assert_eq!(rej_p.props_of_char(x_rej_off).bold, Some(true), "Reject All must restore bold on 'X'");

    // 3. Unequal-byte-length mixed case: non-bold Field("\t\t") (3-byte marker, 2-byte text)
    //    followed by bold plain text "X" (1 byte).
    let make_mixed = |prefix: &str| {
        let mut p = Paragraph::with_text(prefix, plain.clone());
        let at = p.len();
        p.insert_object(at, ruby.clone(), &plain).unwrap();
        let at = p.len();
        p.insert_object(at, field("\t\t"), &plain).unwrap();
        let at = p.len();
        p.insert_text(at, "X", &bold).unwrap();
        p
    };
    let (_, doc_mix) = compare_ruby_docs("ruby-split-mixed-field-and-plain", make_mixed("old "), make_mixed("new "), json!({"whiteSpace": false}));
    let p_mix = doc_mix.body[0].as_para().unwrap();
    let x_mix_off = p_mix.text.find('X').expect("'X' must appear in output");
    assert_eq!(p_mix.props_of_char(x_mix_off).bold, Some(true), "bold plain 'X' after non-bold whitespace field must keep bold");
}

/// #8049 CodeRabbit 4817797839: a long run of ASCII spaces after a Ruby object under
/// `whiteSpace: false` collapses into a single boundary separator token without quadratic rescanning
/// and keeps exact Accept/Reject endpoints.
#[test]
fn compare_ruby_boundary_long_whitespace_run_collapses_after_ruby() {
    let spaces = " ".repeat(100_000);
    let ruby = ruby_with_text("A", "read", false);
    let orig_p = para_with_surrounding_text_and_ruby("old ", ruby.clone(), &format!("{spaces}After"));
    let rev_p = para_with_surrounding_text_and_ruby("new ", ruby.clone(), " After");
    let (_, doc) = compare_ruby_docs("ruby-long-ws-after", orig_p, rev_p, json!({"whiteSpace": false}));
    let p = doc.body[0].as_para().unwrap();
    assert_eq!(p.objects, vec![ruby], "Ruby stays matched across long whitespace collapse");
    let tracked: Vec<(String, bool, bool)> = p
        .run_ranges()
        .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
        .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
        .collect();
    assert_eq!(tracked, vec![("old ".to_string(), false, true), ("new ".to_string(), true, false)]);
    assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), "new A After");
    assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), "old A After");
}

/// #8049 CodeRabbit 4819332929 & #8137: under `whiteSpace: false`, redundant whitespace spanning
/// a Ruby boundary — whether owned by the Ruby base or adjacent plain text, on either edge, in
/// either direction, at word or character granularity, with nonempty or empty readings — collapses
/// without replacing the Ruby guide or tracking a spurious space edit, while moving a single
/// separator, dropping all whitespace, removing/adding the Ruby guide, or enabling `whiteSpace`
/// continues to diff cleanly.
#[test]
fn compare_ruby_redundant_whitespace_across_boundary_keeps_guide_untracked() {
    let tracked_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
            .collect()
    };
    let ruby_readings = |p: &Paragraph| -> Vec<String> {
        p.objects
            .iter()
            .filter_map(|o| match o {
                InlineObject::Ruby { ruby, .. } => Some(ruby.clone()),
                _ => None,
            })
            .collect()
    };
    let para_two_rubies = |r1: InlineObject, mid: &str, r2: InlineObject, tail: &str| {
        let mut p = Paragraph::new();
        p.insert_object(0, r1, &CharProps::default()).unwrap();
        if !mid.is_empty() {
            let at = p.len();
            p.insert_text(at, mid, &CharProps::default()).unwrap();
        }
        let at = p.len();
        p.insert_object(at, r2, &CharProps::default()).unwrap();
        if !tail.is_empty() {
            let at = p.len();
            p.insert_text(at, tail, &CharProps::default()).unwrap();
        }
        p
    };

    // 1. Solo (same_objects path): redundant space across right/left/both/adjacent/ws-only/empty-reading boundaries.
    for (tag, orig_p, rev_p, want_readings, want_text) in [
        (
            "ruby-cross-trail-drop",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B"),
            &["read"][..],
            "A B",
        ),
        (
            "ruby-cross-trail-add",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B"),
            &["read"][..],
            "A  B",
        ),
        (
            "ruby-cross-trail-text-drop",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B"),
            &["read"][..],
            "A B",
        ),
        (
            "ruby-cross-trail-text-add",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B"),
            &["read"][..],
            "A  B",
        ),
        (
            "ruby-cross-lead-drop",
            para_with_prefix_and_ruby("Before ", ruby_with_text(" A", "read", false)),
            para_with_prefix_and_ruby("Before ", ruby_with_text("A", "read", false)),
            &["read"][..],
            "Before A",
        ),
        (
            "ruby-cross-lead-add",
            para_with_prefix_and_ruby("Before ", ruby_with_text("A", "read", false)),
            para_with_prefix_and_ruby("Before ", ruby_with_text(" A", "read", false)),
            &["read"][..],
            "Before  A",
        ),
        (
            "ruby-cross-lead-text-drop",
            para_with_prefix_and_ruby("Before ", ruby_with_text(" A", "read", false)),
            para_with_prefix_and_ruby("Before", ruby_with_text(" A", "read", false)),
            &["read"][..],
            "Before A",
        ),
        (
            "ruby-cross-both-edges",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A ", "read", false), " After"),
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text("A", "read", false), " After"),
            &["read"][..],
            "Before A After",
        ),
        (
            "ruby-cross-adjacent-left-drop",
            para_two_rubies(ruby_with_text("A ", "r1", false), "", ruby_with_text(" B", "r2", false), ""),
            para_two_rubies(ruby_with_text("A", "r1", false), "", ruby_with_text(" B", "r2", false), ""),
            &["r1", "r2"][..],
            "A B",
        ),
        (
            "ruby-cross-adjacent-right-drop",
            para_two_rubies(ruby_with_text("A ", "r1", false), "", ruby_with_text(" B", "r2", false), ""),
            para_two_rubies(ruby_with_text("A ", "r1", false), "", ruby_with_text("B", "r2", false), ""),
            &["r1", "r2"][..],
            "A B",
        ),
        (
            "ruby-cross-ws-only-base",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" ", "read", false), "After"),
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text("", "read", false), "After"),
            &["read"][..],
            "Before After",
        ),
        (
            "ruby-cross-empty-reading-base-drop",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), " B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "", false), " B"),
            &[""][..],
            "A B",
        ),
        (
            "ruby-cross-empty-reading-text-drop",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), " B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), "B"),
            &[""][..],
            "A B",
        ),
    ] {
        let (r, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert_eq!(r["changes"], 0, "{tag}: redundant cross-boundary whitespace must report zero changes: {r}");
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects.len(), want_readings.len(), "{tag}: Ruby must not be replaced");
        assert_eq!(ruby_readings(p), want_readings, "{tag}: Ruby reading mismatch");
        assert!(tracked_runs(&doc).is_empty(), "{tag}: must have no tracked runs");
        assert_eq!(p.plain_text(), want_text, "{tag}: revised text must be kept");
    }

    // 2. word_diff path (word and character levels): an unrelated edit ("old" -> "new") forces
    //    word_diff; the Ruby guide stays untracked with its exact reading and only the real edit
    //    is tracked across both sides, both granularities, both directions, and empty readings.
    for (tag, orig_p, rev_p, level, want_readings, want_acc, want_rej) in [
        (
            "ruby-cross-trail-wd-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B new"),
            "word",
            &["read"][..],
            "A B new",
            "A B old",
        ),
        (
            "ruby-cross-trail-wd-char",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B new"),
            "character",
            &["read"][..],
            "A B new",
            "A B old",
        ),
        (
            "ruby-cross-trail-wd-rev-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B new"),
            "word",
            &["read"][..],
            "A  B new",
            "A  B old",
        ),
        (
            "ruby-cross-trail-text-drop-wd-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B new"),
            "word",
            &["read"][..],
            "A B new",
            "A B old",
        ),
        (
            "ruby-cross-trail-text-drop-wd-char",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B new"),
            "character",
            &["read"][..],
            "A B new",
            "A B old",
        ),
        (
            "ruby-cross-trail-text-add-wd-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B new"),
            "word",
            &["read"][..],
            "A  B new",
            "A  B old",
        ),
        (
            "ruby-cross-trail-text-add-wd-char",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B new"),
            "character",
            &["read"][..],
            "A  B new",
            "A  B old",
        ),
        (
            "ruby-cross-trail-text-adj-edit-drop-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "new"),
            "word",
            &["read"][..],
            "A new",
            "A old",
        ),
        (
            "ruby-cross-trail-text-adj-edit-add-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " new"),
            "word",
            &["read"][..],
            "A  new",
            "A  old",
        ),
        (
            "ruby-cross-trail-text-adj-edit-add-char",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " new"),
            "character",
            &["read"][..],
            "A  new",
            "A  old",
        ),
        (
            "ruby-cross-trail-text-1char-no-fold",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " Xold"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "Xnew"),
            "character",
            &["read"][..],
            "A Xnew",
            "A Xold",
        ),
        (
            "ruby-cross-lead-wd-word",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "read", false), " old"),
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text("A", "read", false), " new"),
            "word",
            &["read"][..],
            "Before A new",
            "Before A old",
        ),
        (
            "ruby-cross-lead-wd-char",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "read", false), " old"),
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text("A", "read", false), " new"),
            "character",
            &["read"][..],
            "Before A new",
            "Before A old",
        ),
        (
            "ruby-cross-lead-text-drop-wd-word",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "read", false), " old"),
            para_with_surrounding_text_and_ruby("Before", ruby_with_text(" A", "read", false), " new"),
            "word",
            &["read"][..],
            "Before A new",
            "Before A old",
        ),
        (
            "ruby-cross-lead-text-drop-wd-char",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "read", false), " old"),
            para_with_surrounding_text_and_ruby("Before", ruby_with_text(" A", "read", false), " new"),
            "character",
            &["read"][..],
            "Before A new",
            "Before A old",
        ),
        (
            "ruby-cross-lead-text-add-wd-word",
            para_with_surrounding_text_and_ruby("Before", ruby_with_text(" A", "read", false), " old"),
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "read", false), " new"),
            "word",
            &["read"][..],
            "Before  A new",
            "Before  A old",
        ),
        (
            "ruby-cross-lead-text-add-wd-char",
            para_with_surrounding_text_and_ruby("Before", ruby_with_text(" A", "read", false), " old"),
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "read", false), " new"),
            "character",
            &["read"][..],
            "Before  A new",
            "Before  A old",
        ),
        (
            "ruby-cross-adjacent-wd",
            para_two_rubies(ruby_with_text("A ", "r1", false), "", ruby_with_text(" B", "r2", false), " old"),
            para_two_rubies(ruby_with_text("A", "r1", false), "", ruby_with_text(" B", "r2", false), " new"),
            "word",
            &["r1", "r2"][..],
            "A B new",
            "A B old",
        ),
        (
            "ruby-cross-between-text-drop-wd-word",
            para_two_rubies(ruby_with_text("A ", "r1", false), " ", ruby_with_text("B", "r2", false), " old"),
            para_two_rubies(ruby_with_text("A ", "r1", false), "", ruby_with_text("B", "r2", false), " new"),
            "word",
            &["r1", "r2"][..],
            "A B new",
            "A B old",
        ),
        (
            "ruby-cross-between-text-add-wd-char",
            para_two_rubies(ruby_with_text("A", "r1", false), "", ruby_with_text(" B", "r2", false), " old"),
            para_two_rubies(ruby_with_text("A", "r1", false), " ", ruby_with_text(" B", "r2", false), " new"),
            "character",
            &["r1", "r2"][..],
            "A  B new",
            "A  B old",
        ),
        (
            "ruby-cross-empty-reading-trail-text-drop-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), "B new"),
            "word",
            &[""][..],
            "A B new",
            "A B old",
        ),
        (
            "ruby-cross-empty-reading-trail-text-add-char",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), "B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), " B new"),
            "character",
            &[""][..],
            "A  B new",
            "A  B old",
        ),
        (
            "ruby-cross-empty-reading-lead-text-drop-char",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "", false), " old"),
            para_with_surrounding_text_and_ruby("Before", ruby_with_text(" A", "", false), " new"),
            "character",
            &[""][..],
            "Before A new",
            "Before A old",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false, "level": level}));
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects.len(), want_readings.len(), "{tag}: Ruby must stay matched in word_diff");
        assert_eq!(ruby_readings(p), want_readings, "{tag}: Ruby reading mismatch");
        for (i, c) in p.text.char_indices() {
            if c == wordcraft_doc::para::OBJ {
                let props = p.props_of_char(i);
                assert!(props.ins.is_none() && props.del.is_none(), "{tag}: Ruby at {i} must not carry ins/del");
            }
        }
        assert_eq!(
            tracked_runs(&doc),
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
            "{tag}: only old->new should be tracked"
        );
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }
}

/// #8049 / #8137 controls for Ruby-boundary whitespace: moving a single separator, dropping all
/// boundary whitespace, enabling `whiteSpace: true`, and removing or adding the Ruby guide at the
/// same boundary (nonempty and empty readings) must still register tracked changes.
#[test]
fn compare_ruby_redundant_whitespace_boundary_controls_and_guide_absent() {
    let tracked_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
            .collect()
    };
    let ruby_readings = |p: &Paragraph| -> Vec<String> {
        p.objects
            .iter()
            .filter_map(|o| match o {
                InlineObject::Ruby { ruby, .. } => Some(ruby.clone()),
                _ => None,
            })
            .collect()
    };
    let doc_after_review_cmd = |doc: &Document, cmd: &str| -> Document {
        let mut s = Session::new(doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&s.doc);
        s.doc
    };
    let para_two_rubies = |r1: InlineObject, r2: InlineObject| {
        let mut p = Paragraph::new();
        p.insert_object(0, r1, &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_object(at, r2, &CharProps::default()).unwrap();
        p
    };

    // 1. Moving a single separator across the Ruby boundary or dropping all boundary spaces MUST
    //    still diff so Accept and Reject preserve exact endpoints.
    for (tag, orig_p, rev_p, want_objs, want_acc, want_rej) in [
        (
            "ruby-moved-trail-to-text",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B"),
            2usize,
            "A B",
            "A B",
        ),
        (
            "ruby-moved-text-to-trail",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B"),
            2usize,
            "A B",
            "A B",
        ),
        (
            "ruby-moved-adjacent",
            para_two_rubies(ruby_with_text("A ", "r1", false), ruby_with_text("B", "r2", false)),
            para_two_rubies(ruby_with_text("A", "r1", false), ruby_with_text(" B", "r2", false)),
            4usize,
            "A B",
            "A B",
        ),
        (
            "ruby-drop-both-boundary-spaces",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), "B new"),
            2usize,
            "AB new",
            "A  B old",
        ),
    ] {
        let (r, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false}));
        assert!(r["changes"].as_u64().unwrap_or(0) >= 1, "{tag}: boundary whitespace semantic change must register");
        assert_eq!(doc.body[0].as_para().unwrap().objects.len(), want_objs, "{tag}: must diff Ruby");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // 2. Control under whiteSpace=true: redundant space across Ruby boundary (both base-owned and
    //    text-owned) is still tracked.
    for (tag, orig_p, rev_p, want_objs, want_acc, want_rej) in [
        (
            "ruby-cross-trail-ws-true",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A", "read", false), " B"),
            2usize,
            "A B",
            "A  B",
        ),
        (
            "ruby-cross-trail-text-ws-true",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), "B new"),
            1usize,
            "A B new",
            "A  B old",
        ),
    ] {
        let (_, doc_ws_true) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": true}));
        assert_eq!(doc_ws_true.body[0].as_para().unwrap().objects.len(), want_objs, "{tag}: whiteSpace=true object count");
        assert_eq!(plain_text_after_review_cmd(&doc_ws_true, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc_ws_true, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // 3. Guide-absent controls at the same boundary (solo and mixed edit, word and character,
    //    nonempty and empty readings): removing or adding a Ruby guide must still register tracked
    //    changes and restore the exact guide/plain endpoints under Accept/Reject.
    for (tag, orig_p, rev_p, level, want_acc_readings, want_acc_text, want_rej_readings, want_rej_text) in [
        (
            "ruby-guide-removed-solo-nonempty",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B"),
            Paragraph::with_text("A B", CharProps::default()),
            "word",
            &[][..],
            "A B",
            &["read"][..],
            "A  B",
        ),
        (
            "ruby-guide-removed-solo-empty-reading",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "", false), " B"),
            Paragraph::with_text("A B", CharProps::default()),
            "word",
            &[][..],
            "A B",
            &[""][..],
            "A  B",
        ),
        (
            "ruby-guide-removed-wd-word",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            Paragraph::with_text("A B new", CharProps::default()),
            "word",
            &[][..],
            "A B new",
            &["read"][..],
            "A  B old",
        ),
        (
            "ruby-guide-removed-wd-char",
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B old"),
            Paragraph::with_text("A B new", CharProps::default()),
            "character",
            &[][..],
            "A B new",
            &["read"][..],
            "A  B old",
        ),
        (
            "ruby-guide-added-wd-word",
            Paragraph::with_text("A B old", CharProps::default()),
            para_with_surrounding_text_and_ruby("", ruby_with_text("A ", "read", false), " B new"),
            "word",
            &["read"][..],
            "A  B new",
            &[][..],
            "A B old",
        ),
        (
            "ruby-guide-removed-lead-wd-char",
            para_with_surrounding_text_and_ruby("Before ", ruby_with_text(" A", "read", false), " old"),
            Paragraph::with_text("Before A new", CharProps::default()),
            "character",
            &[][..],
            "Before A new",
            &["read"][..],
            "Before  A old",
        ),
    ] {
        let (r, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false, "level": level}));
        assert!(r["changes"].as_u64().unwrap_or(0) >= 1, "{tag}: guide-absent control must register changes");
        assert!(!tracked_runs(&doc).is_empty(), "{tag}: guide-absent control must produce tracked runs");
        let acc = doc_after_review_cmd(&doc, "review.acceptAll");
        let acc_p = acc.body[0].as_para().unwrap();
        assert_eq!(ruby_readings(acc_p), want_acc_readings, "{tag}: Accept Ruby readings mismatch");
        assert_eq!(acc_p.plain_text(), want_acc_text, "{tag}: Accept text mismatch");
        let rej = doc_after_review_cmd(&doc, "review.rejectAll");
        let rej_p = rej.body[0].as_para().unwrap();
        assert_eq!(ruby_readings(rej_p), want_rej_readings, "{tag}: Reject Ruby readings mismatch");
        assert_eq!(rej_p.plain_text(), want_rej_text, "{tag}: Reject text mismatch");
    }
}

/// #8137: an empty-base Ruby supplies no whitespace of its own, so a separator on the opposite
/// edge that belongs only to a tracked insertion/deletion must not cause Reject All to lose the
/// sole separator, while a separator present on both sides still collapses redundant whitespace.
#[test]
fn compare_ruby_empty_base_preserves_sole_separator_on_reject() {
    let tracked_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
            .collect()
    };

    for (tag, orig_p, rev_p, level, want_acc, want_rej) in [
        (
            "empty-base-moved-sep-word",
            para_with_surrounding_text_and_ruby("old", ruby_with_text("", "read", false), " B suffix"),
            para_with_surrounding_text_and_ruby("new ", ruby_with_text("", "read", false), "B suffix"),
            "word",
            "new B suffix",
            "old B suffix",
        ),
        (
            "empty-base-moved-sep-char",
            para_with_surrounding_text_and_ruby("old", ruby_with_text("", "read", false), " B suffix"),
            para_with_surrounding_text_and_ruby("new ", ruby_with_text("", "read", false), "B suffix"),
            "character",
            "new B suffix",
            "old B suffix",
        ),
        (
            "empty-base-moved-sep-rev-word",
            para_with_surrounding_text_and_ruby("new ", ruby_with_text("", "read", false), "B suffix"),
            para_with_surrounding_text_and_ruby("old", ruby_with_text("", "read", false), " B suffix"),
            "word",
            "old B suffix",
            "new B suffix",
        ),
        (
            "empty-base-moved-sep-rev-char",
            para_with_surrounding_text_and_ruby("new ", ruby_with_text("", "read", false), "B suffix"),
            para_with_surrounding_text_and_ruby("old", ruby_with_text("", "read", false), " B suffix"),
            "character",
            "old B suffix",
            "new B suffix",
        ),
        (
            "empty-base-moved-sep-before-word",
            para_with_surrounding_text_and_ruby("old ", ruby_with_text("", "read", false), "B suffix"),
            para_with_surrounding_text_and_ruby("new", ruby_with_text("", "read", false), " B suffix"),
            "word",
            "new B suffix",
            "old B suffix",
        ),
        (
            "empty-base-moved-sep-before-char",
            para_with_surrounding_text_and_ruby("old ", ruby_with_text("", "read", false), "B suffix"),
            para_with_surrounding_text_and_ruby("new", ruby_with_text("", "read", false), " B suffix"),
            "character",
            "new B suffix",
            "old B suffix",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false, "level": level}));
        let p = doc.body[0].as_para().unwrap();
        if level == "word" {
            assert_eq!(p.objects.len(), 1, "{tag}: empty-base Ruby should stay matched in word mode");
        }
        let mut acc_s = Session::new(doc.clone());
        acc_s.run("review.acceptAll", &json!({})).unwrap();
        assert_all_revision_indices_valid(&acc_s.doc);
        let acc_p = acc_s.doc.body[0].as_para().unwrap();
        assert_eq!(acc_p.plain_text(), want_acc, "{tag}: Accept mismatch");
        assert_eq!(acc_p.objects.len(), 1, "{tag}: Accept Ruby count mismatch");
        let mut rej_s = Session::new(doc.clone());
        rej_s.run("review.rejectAll", &json!({})).unwrap();
        assert_all_revision_indices_valid(&rej_s.doc);
        let rej_p = rej_s.doc.body[0].as_para().unwrap();
        assert_eq!(rej_p.plain_text(), want_rej, "{tag}: Reject mismatch");
        assert_eq!(rej_p.objects.len(), 1, "{tag}: Reject Ruby count mismatch");
    }

    // Control: when both sides keep an unchanged separator before the empty-base Ruby, the
    // redundant space after it still collapses cleanly at both granularities.
    for level in ["word", "character"] {
        let (_, doc) = compare_ruby_docs(
            "empty-base-shared-sep",
            para_with_surrounding_text_and_ruby("A ", ruby_with_text("", "read", false), " B old"),
            para_with_surrounding_text_and_ruby("A ", ruby_with_text("", "read", false), "B new"),
            json!({"whiteSpace": false, "level": level}),
        );
        assert_eq!(
            tracked_runs(&doc),
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
            "{level}: only old->new should be tracked when both sides keep the separator before empty-base Ruby"
        );
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), "A B new", "{level}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), "A B old", "{level}: Reject mismatch");
    }
}

/// #8137: a bookmark between redundant Ruby-boundary spaces (or a renamed bookmark directly
/// adjacent to Ruby with redundant whitespace inside it) must not leave redundant whitespace
/// tracked at either word or character granularity, and must keep bookmark/space order intact.
#[test]
fn compare_ruby_bookmark_boundary_whitespace_resolves_at_both_granularities() {
    let tracked_text_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .filter_map(|(rng, c)| {
                let text: String = p.text[rng].chars().filter(|&ch| ch != wordcraft_doc::para::OBJ).collect();
                (!text.is_empty()).then_some((text, c.ins.is_some(), c.del.is_some()))
            })
            .collect()
    };
    let para_ruby_bookmark = |ruby: InlineObject, before_bm: &str, bm_name: &str, inside_bm: &str, after_bm: &str| {
        let mut p = Paragraph::new();
        let props = CharProps::default();
        p.insert_object(0, ruby, &props).unwrap();
        let at = p.len();
        if !before_bm.is_empty() {
            p.insert_text(at, before_bm, &props).unwrap();
        }
        let at = p.len();
        p.insert_object(at, InlineObject::BookmarkStart { name: bm_name.into() }, &props).unwrap();
        let at = p.len();
        if !inside_bm.is_empty() {
            p.insert_text(at, inside_bm, &props).unwrap();
        }
        let at = p.len();
        p.insert_object(at, InlineObject::BookmarkEnd { name: bm_name.into() }, &props).unwrap();
        let at = p.len();
        if !after_bm.is_empty() {
            p.insert_text(at, after_bm, &props).unwrap();
        }
        p
    };

    // 1. Bookmark between two redundant text-side spaces after Ruby("A "), forward and reverse.
    for (tag, orig_p, rev_p, level, want_acc, want_rej) in [
        (
            "bm-between-spaces-drop-word",
            para_ruby_bookmark(ruby_with_text("A ", "read", false), " ", "mark", " B", " old"),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "mark", "B", " new"),
            "word",
            "A B new",
            "A B old",
        ),
        (
            "bm-between-spaces-drop-char",
            para_ruby_bookmark(ruby_with_text("A ", "read", false), " ", "mark", " B", " old"),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "mark", "B", " new"),
            "character",
            "A B new",
            "A B old",
        ),
        (
            "bm-between-spaces-add-word",
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "mark", "B", " old"),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), " ", "mark", " B", " new"),
            "word",
            "A   B new",
            "A   B old",
        ),
        (
            "bm-between-spaces-add-char",
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "mark", "B", " old"),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), " ", "mark", " B", " new"),
            "character",
            "A   B new",
            "A   B old",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false, "level": level}));
        assert_eq!(
            tracked_text_runs(&doc),
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
            "{tag}: only old->new text should be tracked"
        );
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // 2. Renamed bookmark directly after Ruby("A ") with redundant space added inside it:
    //    no tracked space text, and the space stays inside the bookmark before the inner text.
    for level in ["word", "character"] {
        let (_, doc) = compare_ruby_docs(
            &format!("renamed-bm-space-{level}"),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "old_mark", "B", ""),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "new_mark", " B", ""),
            json!({"whiteSpace": false, "level": level}),
        );
        assert!(tracked_text_runs(&doc).is_empty(), "{level}: redundant space inside renamed bookmark must not be tracked");
        let mut acc_s = Session::new(doc.clone());
        acc_s.run("review.acceptAll", &json!({})).unwrap();
        let acc_p = acc_s.doc.body[0].as_para().unwrap();
        assert_eq!(acc_p.plain_text(), "A  B", "{level}: Accept plain text mismatch");
        assert_eq!(acc_p.text, format!("{}{} B{}", wordcraft_doc::para::OBJ, wordcraft_doc::para::OBJ, wordcraft_doc::para::OBJ));

        let (_, doc_edit) = compare_ruby_docs(
            &format!("renamed-bm-space-edit-{level}"),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "old_mark", "old", ""),
            para_ruby_bookmark(ruby_with_text("A ", "read", false), "", "new_mark", " new", ""),
            json!({"whiteSpace": false, "level": level}),
        );
        assert_eq!(
            tracked_text_runs(&doc_edit),
            vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
            "{level}: only old->new text should be tracked inside renamed bookmark"
        );
        assert_eq!(plain_text_after_review_cmd(&doc_edit, "review.acceptAll"), "A  new", "{level}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc_edit, "review.rejectAll"), "A  old", "{level}: Reject mismatch");
    }
}

/// #8137: in word mode with `whiteSpace: false`, redundant trailing spaces attached to an edited
/// word immediately before a matched Ruby whose base already supplies leading whitespace must not
/// be tracked as part of the deletion or insertion (matching character mode), while controls where
/// the Ruby base has no leading space or `whiteSpace: true` is set still track the spaces.
#[test]
fn compare_ruby_edited_word_leading_boundary_spaces_not_tracked_in_word_mode() {
    let tracked_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
            .collect()
    };

    for (tag, orig_p, rev_p, level, want_del, want_ins, want_acc, want_rej) in [
        (
            "edited-word-drop-2sp-word",
            para_with_surrounding_text_and_ruby("old  ", ruby_with_text(" A", "read", false), ""),
            para_with_surrounding_text_and_ruby("new", ruby_with_text(" A", "read", false), ""),
            "word",
            "old",
            "new",
            "new A",
            "old A",
        ),
        (
            "edited-word-drop-2sp-char",
            para_with_surrounding_text_and_ruby("old  ", ruby_with_text(" A", "read", false), ""),
            para_with_surrounding_text_and_ruby("new", ruby_with_text(" A", "read", false), ""),
            "character",
            "old",
            "new",
            "new A",
            "old A",
        ),
        (
            "edited-word-add-2sp-word",
            para_with_surrounding_text_and_ruby("new", ruby_with_text(" A", "read", false), ""),
            para_with_surrounding_text_and_ruby("old  ", ruby_with_text(" A", "read", false), ""),
            "word",
            "new",
            "old",
            "old   A",
            "new   A",
        ),
        (
            "edited-word-add-2sp-char",
            para_with_surrounding_text_and_ruby("new", ruby_with_text(" A", "read", false), ""),
            para_with_surrounding_text_and_ruby("old  ", ruby_with_text(" A", "read", false), ""),
            "character",
            "new",
            "old",
            "old   A",
            "new   A",
        ),
        (
            "edited-word-drop-1sp-word",
            para_with_surrounding_text_and_ruby("old ", ruby_with_text(" A", "read", false), ""),
            para_with_surrounding_text_and_ruby("new", ruby_with_text(" A", "read", false), ""),
            "word",
            "old",
            "new",
            "new A",
            "old A",
        ),
    ] {
        let (_, doc) = compare_ruby_docs(tag, orig_p, rev_p, json!({"whiteSpace": false, "level": level}));
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects.len(), 1, "{tag}: Ruby must stay matched");
        assert_eq!(
            tracked_runs(&doc),
            vec![(want_del.to_string(), false, true), (want_ins.to_string(), true, false)],
            "{tag}: redundant boundary spaces must not be tracked"
        );
        assert_eq!(plain_text_after_review_cmd(&doc, "review.acceptAll"), want_acc, "{tag}: Accept mismatch");
        assert_eq!(plain_text_after_review_cmd(&doc, "review.rejectAll"), want_rej, "{tag}: Reject mismatch");
    }

    // Control 1: Ruby base has no leading space, so dropping "  " removes the sole separator and
    // must remain tracked.
    let (_, doc_no_ws_base) = compare_ruby_docs(
        "edited-word-sole-sep-dropped",
        para_with_surrounding_text_and_ruby("old  ", ruby_with_text("A", "read", false), ""),
        para_with_surrounding_text_and_ruby("new", ruby_with_text("A", "read", false), ""),
        json!({"whiteSpace": false, "level": "word"}),
    );
    assert_eq!(tracked_runs(&doc_no_ws_base), vec![("old  ".to_string(), false, true), ("new".to_string(), true, false)]);
    assert_eq!(plain_text_after_review_cmd(&doc_no_ws_base, "review.acceptAll"), "newA");
    assert_eq!(plain_text_after_review_cmd(&doc_no_ws_base, "review.rejectAll"), "old  A");

    // Control 2: whiteSpace=true still tracks the spaces.
    let (_, doc_ws_true) = compare_ruby_docs(
        "edited-word-ws-true",
        para_with_surrounding_text_and_ruby("old  ", ruby_with_text(" A", "read", false), ""),
        para_with_surrounding_text_and_ruby("new", ruby_with_text(" A", "read", false), ""),
        json!({"whiteSpace": true, "level": "word"}),
    );
    assert_eq!(tracked_runs(&doc_ws_true), vec![("old  ".to_string(), false, true), ("new".to_string(), true, false)]);
    assert_eq!(plain_text_after_review_cmd(&doc_ws_true, "review.acceptAll"), "new A");
    assert_eq!(plain_text_after_review_cmd(&doc_ws_true, "review.rejectAll"), "old   A");
}

/// #8137: structural scale regression for long interleaved bookmark+space runs beside a Ruby
/// guide (both matched bookmarks after `Ruby("A ")` and unmatched/deleted bookmarks plus flanking
/// transparent bookmarks around empty-base `Ruby("")`). Verifies exact tracked runs and Accept/Reject
/// plain text without wall-clock timing thresholds.
#[test]
fn compare_ruby_boundary_interleaved_bookmark_space_scale() {
    const PAIRS: usize = 8_000;
    let props = CharProps::default();
    let push_text = |p: &mut Paragraph, s: &str| {
        let at = p.len();
        p.insert_text(at, s, &props).unwrap();
    };
    let push_obj = |p: &mut Paragraph, obj: InlineObject| {
        let at = p.len();
        p.insert_object(at, obj, &props).unwrap();
    };
    let tracked_text_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .filter_map(|(rng, c)| {
                let text: String = p.text[rng].chars().filter(|&ch| ch != wordcraft_doc::para::OBJ).collect();
                (!text.is_empty()).then_some((text, c.ins.is_some(), c.del.is_some()))
            })
            .collect()
    };

    // 1. Matched bookmarks: Ruby("A ") + 8,000 bookmark pairs each enclosing " " + "B old"/"B new".
    let build_matched = |tail: &str| {
        let mut p = Paragraph::new();
        push_obj(&mut p, ruby_with_text("A ", "read", false));
        for k in 0..PAIRS {
            let name = format!("bm_{k}");
            push_obj(&mut p, InlineObject::BookmarkStart { name: name.clone() });
            push_text(&mut p, " ");
            push_obj(&mut p, InlineObject::BookmarkEnd { name });
        }
        push_text(&mut p, tail);
        p
    };
    let (_, matched_doc) =
        compare_ruby_docs("ruby-scale-matched-8k", build_matched("B old"), build_matched("B new"), json!({"whiteSpace": false, "level": "word"}));
    assert_eq!(
        tracked_text_runs(&matched_doc),
        vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
        "matched 8k bookmark-space run must track only old->new"
    );
    let spaces = " ".repeat(PAIRS);
    assert_eq!(plain_text_after_review_cmd(&matched_doc, "review.acceptAll"), format!("A {spaces}B new"));
    assert_eq!(plain_text_after_review_cmd(&matched_doc, "review.rejectAll"), format!("A {spaces}B old"));

    // 2. Unmatched/deleted bookmarks + flanking transparent bookmarks around empty-base Ruby("").
    let mut unmatched_orig = Paragraph::new();
    push_text(&mut unmatched_orig, "A ");
    for k in 0..PAIRS {
        let name = format!("pre_{k}");
        push_obj(&mut unmatched_orig, InlineObject::BookmarkStart { name: name.clone() });
        push_obj(&mut unmatched_orig, InlineObject::BookmarkEnd { name });
    }
    push_obj(&mut unmatched_orig, ruby_with_text("", "read", false));
    for k in 0..PAIRS {
        let name = format!("del_{k}");
        push_obj(&mut unmatched_orig, InlineObject::BookmarkStart { name: name.clone() });
        push_text(&mut unmatched_orig, " ");
        push_obj(&mut unmatched_orig, InlineObject::BookmarkEnd { name });
    }
    push_text(&mut unmatched_orig, "B old");

    let mut unmatched_rev = Paragraph::new();
    push_text(&mut unmatched_rev, "A ");
    push_obj(&mut unmatched_rev, ruby_with_text("", "read", false));
    push_text(&mut unmatched_rev, "B new");

    let (_, unmatched_doc) =
        compare_ruby_docs("ruby-scale-unmatched-empty-base-8k", unmatched_orig, unmatched_rev, json!({"whiteSpace": false, "level": "word"}));
    assert_eq!(
        tracked_text_runs(&unmatched_doc),
        vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
        "unmatched 8k bookmark-space run beside empty-base Ruby must suppress redundant spaces and track only old->new"
    );
    assert_eq!(plain_text_after_review_cmd(&unmatched_doc, "review.acceptAll"), "A B new");
    assert_eq!(plain_text_after_review_cmd(&unmatched_doc, "review.rejectAll"), "A B old");
}

/// #8137: when a matched Ruby guide emits an empty base from the revised side (while the original
/// side had a whitespace-only base matched via adjacent whitespace), `RubyWsCtx` must track
/// surviving whitespace from the emitted token so empty emitted bases do not clear the surrounding
/// whitespace state (in both the forward `advance_a` pass and backward `surviving_after_a` pass).
#[test]
fn compare_ruby_empty_emitted_base_preserves_surviving_whitespace_state() {
    let props = CharProps::default();
    let push_text = |p: &mut Paragraph, s: &str| {
        let at = p.len();
        p.insert_text(at, s, &props).unwrap();
    };
    let push_obj = |p: &mut Paragraph, obj: InlineObject| {
        let at = p.len();
        p.insert_object(at, obj, &props).unwrap();
    };
    let tracked_runs = |doc: &Document| -> Vec<(String, bool, bool)> {
        let p = doc.body[0].as_para().unwrap();
        p.run_ranges()
            .filter(|(_, c)| c.ins.is_some() || c.del.is_some())
            .map(|(rng, c)| (p.text[rng].to_string(), c.ins.is_some(), c.del.is_some()))
            .collect()
    };

    // Forward pass: "X " + Ruby(" ", r1) + Ruby("", r2) + " Y old"
    //           vs  "X " + Ruby("",  r1) + Ruby("", r2) + "Y new"
    let mut fwd_orig = Paragraph::new();
    push_text(&mut fwd_orig, "X ");
    push_obj(&mut fwd_orig, ruby_with_text(" ", "r1", false));
    push_obj(&mut fwd_orig, ruby_with_text("", "r2", false));
    push_text(&mut fwd_orig, " Y old");

    let mut fwd_rev = Paragraph::new();
    push_text(&mut fwd_rev, "X ");
    push_obj(&mut fwd_rev, ruby_with_text("", "r1", false));
    push_obj(&mut fwd_rev, ruby_with_text("", "r2", false));
    push_text(&mut fwd_rev, "Y new");

    let (_, fwd_doc) = compare_ruby_docs("ruby-empty-emitted-fwd", fwd_orig, fwd_rev, json!({"whiteSpace": false, "level": "word"}));
    assert_eq!(fwd_doc.body[0].as_para().unwrap().objects.len(), 2, "both Ruby guides must remain matched");
    assert_eq!(
        tracked_runs(&fwd_doc),
        vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
        "redundant space after empty-base r2 must not be tracked when emitted r1 base is empty"
    );
    assert_eq!(plain_text_after_review_cmd(&fwd_doc, "review.acceptAll"), "X Y new");
    assert_eq!(plain_text_after_review_cmd(&fwd_doc, "review.rejectAll"), "X Y old");

    // Backward pass (symmetric): "old " + Ruby("", r2) + Ruby(" ", r1) + " X"
    //                        vs  "new"  + Ruby("", r2) + Ruby("",  r1) + " X"
    let mut bwd_orig = Paragraph::new();
    push_text(&mut bwd_orig, "old ");
    push_obj(&mut bwd_orig, ruby_with_text("", "r2", false));
    push_obj(&mut bwd_orig, ruby_with_text(" ", "r1", false));
    push_text(&mut bwd_orig, " X");

    let mut bwd_rev = Paragraph::new();
    push_text(&mut bwd_rev, "new");
    push_obj(&mut bwd_rev, ruby_with_text("", "r2", false));
    push_obj(&mut bwd_rev, ruby_with_text("", "r1", false));
    push_text(&mut bwd_rev, " X");

    let (_, bwd_doc) = compare_ruby_docs("ruby-empty-emitted-bwd", bwd_orig, bwd_rev, json!({"whiteSpace": false, "level": "word"}));
    assert_eq!(bwd_doc.body[0].as_para().unwrap().objects.len(), 2, "both Ruby guides must remain matched");
    assert_eq!(
        tracked_runs(&bwd_doc),
        vec![("old".to_string(), false, true), ("new".to_string(), true, false)],
        "redundant trailing space before empty-base r2 must not be tracked when emitted r1 base is empty"
    );
    assert_eq!(plain_text_after_review_cmd(&bwd_doc, "review.acceptAll"), "new X");
    assert_eq!(plain_text_after_review_cmd(&bwd_doc, "review.rejectAll"), "old X");
}

/// #8137: appending N adjacent matched Ruby guides in `word_diff` must not rescan the output
/// paragraph prefix via `Paragraph::objects_before` on each guide (which would be O(N^2) in
/// `wordcraft_doc::work::count`).
#[test]
fn compare_ruby_adjacent_matched_guides_append_is_linear() {
    let build_para = |n: usize, tail: &str| {
        let mut p = Paragraph::new();
        let props = CharProps::default();
        for _ in 0..n {
            p.text.push(wordcraft_doc::para::OBJ);
            p.objects.push(ruby_with_text("漢", "かん", false));
        }
        p.text.push_str(tail);
        p.runs.push(wordcraft_doc::para::Run { len: p.text.len(), props });
        p
    };
    let measure = |tag: &str, n: usize| -> (u64, Document) {
        let mut orig = Document::new();
        orig.body = vec![para_block(build_para(n, " old"))];
        let mut rev = Document::new();
        rev.body = vec![para_block(build_para(n, " new"))];
        let rev_path = save_temp_json(tag, &rev);
        let params = json!({"path": rev_path.to_string_lossy(), "whiteSpace": false, "level": "word"});
        let mut s = Session::new(orig);
        let steps = wordcraft_doc::work::count(|| {
            s.run("review.compare", &params).unwrap();
        });
        let _ = std::fs::remove_file(&rev_path);
        assert_all_revision_indices_valid(&s.doc);
        (steps, s.doc)
    };

    let (small_steps, small_doc) = measure("ruby-append-500", 500);
    let (big_steps, big_doc) = measure("ruby-append-4000", 4_000);

    assert_eq!(small_doc.body[0].as_para().unwrap().objects.len(), 500);
    assert_eq!(big_doc.body[0].as_para().unwrap().objects.len(), 4_000);
    assert_eq!(plain_text_after_review_cmd(&small_doc, "review.acceptAll"), format!("{} new", "漢".repeat(500)));
    assert_eq!(plain_text_after_review_cmd(&small_doc, "review.rejectAll"), format!("{} old", "漢".repeat(500)));
    // 8x input size must scale linearly (not 64x quadratic); allow generous slack for O(N) scans.
    assert!(
        big_steps <= small_steps.saturating_mul(16).saturating_add(4_000),
        "8x Ruby count must not scale quadratically: N=500 took {small_steps} steps, N=4000 took {big_steps} steps"
    );
}

/// #8137: when `coalesce_ws_before_ruby` merges trailing whitespace from a separate run or
/// flattened field (e.g. plain `"new "` + bold `Field("\t")` before `Ruby(" A")`), emitting the
/// kept trailing slice (`InsKeepTrailWs` / `KeepIns`) must use each contributing source span's
/// formatting so bold formatting is preserved through Compare and Accept All.
#[test]
fn compare_ruby_coalesced_trailing_ws_slice_preserves_per_span_formatting() {
    let field = |result: &str| InlineObject::Field {
        instr: "MERGEFIELD probe".into(),
        result: result.into(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let plain = CharProps::default();
    let ruby = ruby_with_text(" A", "read", false);

    // 1. InsKeepTrailWs with flattened bold Field("\t"): "old" + Ruby(" A") vs "new " + bold Field("\t") + Ruby(" A").
    let mut orig1 = Paragraph::with_text("old", plain.clone());
    let at = orig1.len();
    orig1.insert_object(at, ruby.clone(), &plain).unwrap();

    let mut rev1 = Paragraph::with_text("new ", plain.clone());
    let at = rev1.len();
    rev1.insert_object(at, field("\t"), &bold).unwrap();
    let at = rev1.len();
    rev1.insert_object(at, ruby.clone(), &plain).unwrap();

    let (_, doc1) = compare_ruby_docs("ruby-trail-ws-bold-field", orig1, rev1, json!({"whiteSpace": false, "level": "word"}));
    let p1 = doc1.body[0].as_para().unwrap();
    assert_eq!(p1.objects.len(), 1, "Ruby must remain matched");
    let sp_off = p1.text.find(' ').expect("kept space must appear");
    let tab_off = p1.text.find('\t').expect("kept tab must appear");
    assert_eq!(p1.props_of_char(sp_off).bold, None, "plain space must remain unbolded");
    assert_eq!(p1.props_of_char(tab_off).bold, Some(true), "bold field tab must keep bold formatting");
    assert!(p1.props_of_char(tab_off).ins.is_none() && p1.props_of_char(tab_off).del.is_none(), "kept tab must be untracked");

    let mut acc1 = Session::new(doc1);
    acc1.run("review.acceptAll", &json!({})).unwrap();
    let acc_p1 = acc1.doc.body[0].as_para().unwrap();
    assert_eq!(acc_p1.plain_text(), "new \t A");
    let acc_sp = acc_p1.text.find(' ').unwrap();
    let acc_tab = acc_p1.text.find('\t').unwrap();
    assert_eq!(acc_p1.props_of_char(acc_sp).bold, None, "Accept All must keep space unbolded");
    assert_eq!(acc_p1.props_of_char(acc_tab).bold, Some(true), "Accept All must preserve bold on tab");

    // 2. InsKeepTrailWs with plain-text multi-run trailing whitespace ("new " plain + " " bold).
    let mut orig2 = Paragraph::with_text("old", plain.clone());
    let at = orig2.len();
    orig2.insert_object(at, ruby.clone(), &plain).unwrap();

    let mut rev2 = Paragraph::with_text("new ", plain.clone());
    let at = rev2.len();
    rev2.insert_text(at, " ", &bold).unwrap();
    let at = rev2.len();
    rev2.insert_object(at, ruby.clone(), &plain).unwrap();

    let (_, doc2) = compare_ruby_docs("ruby-trail-ws-bold-space", orig2, rev2, json!({"whiteSpace": false, "level": "word"}));
    let mut acc2 = Session::new(doc2);
    acc2.run("review.acceptAll", &json!({})).unwrap();
    let acc_p2 = acc2.doc.body[0].as_para().unwrap();
    assert_eq!(acc_p2.plain_text(), "new   A");
    let sp1 = acc_p2.text.find(' ').unwrap();
    assert_eq!(acc_p2.props_of_char(sp1).bold, None, "first space must stay plain");
    assert_eq!(acc_p2.props_of_char(sp1 + 1).bold, Some(true), "second bold space must keep bold");

    // 3. KeepIns standalone coalesced whitespace: plain " " + bold Field("\t") before Ruby(" A").
    let mut orig3 = Paragraph::new();
    orig3.insert_object(0, ruby.clone(), &plain).unwrap();
    let at = orig3.len();
    orig3.insert_text(at, " old", &plain).unwrap();

    let mut rev3 = Paragraph::with_text(" ", plain.clone());
    let at = rev3.len();
    rev3.insert_object(at, field("\t"), &bold).unwrap();
    let at = rev3.len();
    rev3.insert_object(at, ruby, &plain).unwrap();
    let at = rev3.len();
    rev3.insert_text(at, " new", &plain).unwrap();

    let (_, doc3) = compare_ruby_docs("ruby-keepins-bold-field", orig3, rev3, json!({"whiteSpace": false, "level": "word"}));
    let mut acc3 = Session::new(doc3);
    acc3.run("review.acceptAll", &json!({})).unwrap();
    let acc_p3 = acc3.doc.body[0].as_para().unwrap();
    assert_eq!(acc_p3.plain_text(), " \t A new");
    let sp3 = acc_p3.text.find(' ').unwrap();
    let tab3 = acc_p3.text.find('\t').unwrap();
    assert_eq!(acc_p3.props_of_char(sp3).bold, None, "KeepIns plain space must stay plain");
    assert_eq!(acc_p3.props_of_char(tab3).bold, Some(true), "KeepIns bold field tab must keep bold");
}

/// #8137: word tokens only terminate on ASCII `' '`, not on tabs, run changes, or flattened-field
/// boundaries, so `"\t "` inside a coalesced or standalone kept-whitespace token spans two source
/// runs. Both `InsKeepTrailWs` and `KeepIns` must preserve per-run and per-field formatting on
/// BOTH sides of the tab (without spilling bold onto a plain or italic space) through Compare and
/// Accept All.
#[test]
fn compare_ruby_kept_ws_preserves_mid_token_run_and_field_transitions() {
    let field = |result: &str| InlineObject::Field {
        instr: "MERGEFIELD probe".into(),
        result: result.into(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    let ruby = ruby_with_text(" A", "read", false);
    let params = json!({"whiteSpace": false, "level": "word"});

    // Helper: check bold/italic on every byte of `p` at the given offsets (both in the Compare
    // result, where kept whitespace must also be untracked, and after Accept All).
    let verify_ws_triplet =
        |tag: &str, orig: Paragraph, rev: Paragraph, expected_accept: &str, after_italic: bool, tabs_len: usize, has_before_space: bool| {
            let (_, doc) = compare_ruby_docs(tag, orig, rev, params.clone());
            let p = doc.body[0].as_para().unwrap();
            assert_eq!(p.objects.len(), 1, "{tag}: Ruby must remain matched");
            let check_para = |para: &Paragraph, phase: &str, require_untracked: bool| {
                let tab_off = para.text.find('\t').expect("kept tab must appear");
                if has_before_space {
                    let before_off = tab_off - 1;
                    assert_eq!(para.text.as_bytes()[before_off], b' ', "{tag} ({phase}): space before tab");
                    let bp = para.props_of_char(before_off);
                    assert_eq!(bp.bold, None, "{tag} ({phase}): space before tab must stay plain");
                    assert_eq!(bp.italic, None, "{tag} ({phase}): space before tab must not be italic");
                    if require_untracked {
                        assert!(bp.ins.is_none() && bp.del.is_none(), "{tag} ({phase}): space before tab must be untracked");
                    }
                }
                for k in 0..tabs_len {
                    let tp = para.props_of_char(tab_off + k);
                    assert_eq!(para.text.as_bytes()[tab_off + k], b'\t', "{tag} ({phase}): tab byte {k}");
                    assert_eq!(tp.bold, Some(true), "{tag} ({phase}): tab byte {k} must keep bold");
                    assert_eq!(tp.italic, None, "{tag} ({phase}): tab byte {k} must not be italic");
                    if require_untracked {
                        assert!(tp.ins.is_none() && tp.del.is_none(), "{tag} ({phase}): tab byte {k} must be untracked");
                    }
                }
                let after_off = tab_off + tabs_len;
                assert_eq!(para.text.as_bytes()[after_off], b' ', "{tag} ({phase}): space after tab");
                let ap = para.props_of_char(after_off);
                assert_eq!(ap.bold, None, "{tag} ({phase}): space after tab must not inherit bold");
                assert_eq!(ap.italic, after_italic.then_some(true), "{tag} ({phase}): space after tab must preserve its own italic state");
                if require_untracked {
                    assert!(ap.ins.is_none() && ap.del.is_none(), "{tag} ({phase}): space after tab must be untracked");
                }
            };
            check_para(p, "compare", true);

            let mut acc = Session::new(doc);
            acc.run("review.acceptAll", &json!({})).unwrap();
            let acc_p = acc.doc.body[0].as_para().unwrap();
            assert_eq!(acc_p.plain_text(), expected_accept, "{tag}: Accept All text");
            check_para(acc_p, "acceptAll", false);
        };

    // Row 1 (InsKeepTrailWs): "old" + Ruby(" A") vs "new " + bold("\t") + trailing_space + Ruby(" A")
    for (tag, use_field, tabs, after_props, after_italic) in [
        ("ins-keep-literal-tab-plain-sp", false, "\t", &plain, false),
        ("ins-keep-field-tab-plain-sp", true, "\t", &plain, false),
        ("ins-keep-literal-tab-italic-sp", false, "\t", &italic, true),
        // Field("\t\t\t") has 3 output bytes == 3-byte OBJ marker: equal source/output length
        // across a field boundary must still map the following space to its own run.
        ("ins-keep-field-3tabs-plain-sp", true, "\t\t\t", &plain, false),
    ] {
        let mut orig = Paragraph::with_text("old", plain.clone());
        let at = orig.len();
        orig.insert_object(at, ruby.clone(), &plain).unwrap();

        let mut rev = Paragraph::with_text("new ", plain.clone());
        let at = rev.len();
        if use_field {
            rev.insert_object(at, field(tabs), &bold).unwrap();
        } else {
            rev.insert_text(at, tabs, &bold).unwrap();
        }
        let at = rev.len();
        rev.insert_text(at, " ", after_props).unwrap();
        let at = rev.len();
        rev.insert_object(at, ruby.clone(), &plain).unwrap();

        verify_ws_triplet(tag, orig, rev, &format!("new {tabs}  A"), after_italic, tabs.len(), true);
    }

    // Row 2 (KeepIns): Ruby(" A") + " old" vs leading_space + bold("\t") + trailing_space + Ruby(" A") + " new"
    for (tag, leading_space, use_field, after_props, after_italic) in [
        ("keepins-literal-tab-plain-sp", true, false, &plain, false),
        ("keepins-field-tab-plain-sp", true, true, &plain, false),
        ("keepins-literal-tab-italic-sp", true, false, &italic, true),
        // Standalone uncoalesced KeepIns token ("\t ") with no preceding space token.
        ("keepins-standalone-tab-plain-sp", false, false, &plain, false),
    ] {
        let mut orig = Paragraph::new();
        orig.insert_object(0, ruby.clone(), &plain).unwrap();
        let at = orig.len();
        orig.insert_text(at, " old", &plain).unwrap();

        let mut rev = Paragraph::new();
        if leading_space {
            rev.insert_text(0, " ", &plain).unwrap();
        }
        let at = rev.len();
        if use_field {
            rev.insert_object(at, field("\t"), &bold).unwrap();
        } else {
            rev.insert_text(at, "\t", &bold).unwrap();
        }
        let at = rev.len();
        rev.insert_text(at, " ", after_props).unwrap();
        let at = rev.len();
        rev.insert_object(at, ruby.clone(), &plain).unwrap();
        let at = rev.len();
        rev.insert_text(at, " new", &plain).unwrap();

        let expected = if leading_space { " \t  A new" } else { "\t  A new" };
        verify_ws_triplet(tag, orig, rev, expected, after_italic, 1, leading_space);
    }
}

/// #8137: emitting N alternating-style coalesced whitespace spans before a matched Ruby guide must
/// append runs in O(N) total work rather than rescanning the growing run list via `insert_text`
/// (`insert_run` + `normalize`, which would be O(N^2) in run visits).
#[test]
fn compare_ruby_coalesced_ws_alternating_styles_emit_is_linear() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    let ruby = ruby_with_text(" A", "read", false);

    // Build `"new "` + N alternating bold/italic ASCII spaces + Ruby(" A") in O(N).
    let build_ins_keep_rev = |n: usize| {
        let mut p = Paragraph::new();
        p.text.push_str("new ");
        p.runs.push(wordcraft_doc::para::Run { len: 4, props: plain.clone() });
        for k in 0..n {
            p.text.push(' ');
            p.runs.push(wordcraft_doc::para::Run { len: 1, props: if k % 2 == 0 { bold.clone() } else { italic.clone() } });
        }
        p.text.push(wordcraft_doc::para::OBJ);
        p.objects.push(ruby.clone());
        p.runs.push(wordcraft_doc::para::Run { len: wordcraft_doc::para::OBJ.len_utf8(), props: plain.clone() });
        p
    };

    // Build `" "` + N alternating bold/italic ASCII spaces + Ruby(" A") + `" new"` in O(N).
    let build_keepins_rev = |n: usize| {
        let mut p = Paragraph::new();
        p.text.push(' ');
        p.runs.push(wordcraft_doc::para::Run { len: 1, props: plain.clone() });
        for k in 0..n {
            p.text.push(' ');
            p.runs.push(wordcraft_doc::para::Run { len: 1, props: if k % 2 == 0 { bold.clone() } else { italic.clone() } });
        }
        p.text.push(wordcraft_doc::para::OBJ);
        p.objects.push(ruby.clone());
        p.text.push_str(" new");
        p.runs.push(wordcraft_doc::para::Run { len: wordcraft_doc::para::OBJ.len_utf8() + 4, props: plain.clone() });
        p
    };

    let measure = |tag: &str, orig_para: Paragraph, rev_para: Paragraph| -> (u64, Document) {
        let mut orig = Document::new();
        orig.body = vec![para_block(orig_para)];
        let mut rev = Document::new();
        rev.body = vec![para_block(rev_para)];
        let rev_path = save_temp_json(tag, &rev);
        let params = json!({"path": rev_path.to_string_lossy(), "whiteSpace": false, "level": "word"});
        let mut s = Session::new(orig);
        let steps = wordcraft_doc::work::count(|| {
            s.run("review.compare", &params).unwrap();
        });
        let _ = std::fs::remove_file(&rev_path);
        assert_all_revision_indices_valid(&s.doc);
        (steps, s.doc)
    };

    // 1. InsKeepTrailWs path: "old" + Ruby(" A") vs "new " + N alternating bold/italic spaces + Ruby(" A").
    let mut orig1 = Paragraph::with_text("old", plain.clone());
    let at = orig1.len();
    orig1.insert_object(at, ruby.clone(), &plain).unwrap();

    let (small_steps, small_doc) = measure("ruby-ws-alt-inskeep-500", orig1.clone(), build_ins_keep_rev(500));
    let (big_steps, big_doc) = measure("ruby-ws-alt-inskeep-4000", orig1, build_ins_keep_rev(4_000));
    eprintln!(
        "InsKeepTrailWs alternating spaces steps: N=500 -> {small_steps}, N=4000 -> {big_steps} ({:.2}x)",
        big_steps as f64 / small_steps.max(1) as f64
    );
    assert!(small_steps > 0, "work counter must observe run emissions/scans");
    assert!(
        big_steps <= small_steps.saturating_mul(16).saturating_add(4_000),
        "InsKeepTrailWs 8x alternating spaces must scale linearly, not quadratically: N=500 took {small_steps} steps, N=4000 took {big_steps} steps"
    );

    // Verify exact run count, normalization invariant, and per-space bold/italic styling.
    for (n, doc) in [(500usize, &small_doc), (4_000usize, &big_doc)] {
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.objects.len(), 1, "Ruby must stay matched");
        assert_eq!(p.runs.len(), n + 4, "expected del(old) + ins(new) + plain(' ') + N alt spaces + plain(Ruby)");
        let mut norm = p.clone();
        norm.normalize();
        assert_eq!(p.runs, norm.runs, "emitted runs must already be normalized");
        assert_eq!(p.runs.iter().map(|r| r.len).sum::<usize>(), p.text.len(), "runs must cover text exactly");
        let first_alt = p.text.find(' ').unwrap() + 1;
        for k in [0usize, 1, n / 2, n - 2, n - 1] {
            let props = p.props_of_char(first_alt + k);
            assert_eq!(props.bold, (k % 2 == 0).then_some(true), "space {k} bold mismatch");
            assert_eq!(props.italic, (k % 2 == 1).then_some(true), "space {k} italic mismatch");
            assert!(props.ins.is_none() && props.del.is_none(), "space {k} must remain untracked");
        }
    }
    assert_eq!(plain_text_after_review_cmd(&small_doc, "review.acceptAll"), format!("new {} A", " ".repeat(500)));

    // 2. KeepIns path: Ruby(" A") + " old" vs " " + N alternating bold/italic spaces + Ruby(" A") + " new".
    let mut orig2 = Paragraph::new();
    orig2.insert_object(0, ruby.clone(), &plain).unwrap();
    let at = orig2.len();
    orig2.insert_text(at, " old", &plain).unwrap();

    let (small_k, small_kdoc) = measure("ruby-ws-alt-keepins-500", orig2.clone(), build_keepins_rev(500));
    let (big_k, big_kdoc) = measure("ruby-ws-alt-keepins-4000", orig2, build_keepins_rev(4_000));
    eprintln!("KeepIns alternating spaces steps: N=500 -> {small_k}, N=4000 -> {big_k} ({:.2}x)", big_k as f64 / small_k.max(1) as f64);
    assert!(small_k > 0, "KeepIns work counter must observe run emissions/scans");
    assert!(
        big_k <= small_k.saturating_mul(16).saturating_add(4_000),
        "KeepIns 8x alternating spaces must scale linearly, not quadratically: N=500 took {small_k} steps, N=4000 took {big_k} steps"
    );
    let pk = big_kdoc.body[0].as_para().unwrap();
    let mut norm_k = pk.clone();
    norm_k.normalize();
    assert_eq!(pk.runs, norm_k.runs, "KeepIns emitted runs must already be normalized");
    assert_eq!(plain_text_after_review_cmd(&small_kdoc, "review.acceptAll"), format!(" {} A new", " ".repeat(500)));
}

/// #8137: ordinary diff operations (`Same`, `Del`, `Ins`) on coalesced text before a Ruby guide
/// must preserve per-span source formatting and formatting revisions through Accept All / Reject
/// All while emitting runs directly in O(N) time.
#[test]
fn compare_ruby_coalesced_ordinary_ops_preserve_per_span_formatting() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    let ruby = ruby_with_text("A", "read", false);

    let build_para = |prefix: &str, second_sp: &str, second_props: &CharProps, suffix: &str| -> Paragraph {
        let mut p = Paragraph::with_text(prefix, plain.clone());
        if !second_sp.is_empty() {
            let at = p.len();
            p.insert_text(at, second_sp, second_props).unwrap();
        }
        let at = p.len();
        p.insert_object(at, ruby.clone(), &plain).unwrap();
        if !suffix.is_empty() {
            let at = p.len();
            p.insert_text(at, suffix, &plain).unwrap();
        }
        p
    };

    let resolve_para = |doc: &Document, cmd: &str| -> Paragraph {
        let mut s = Session::new(doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&s.doc);
        s.doc.body[0].as_para().unwrap().clone()
    };

    // 1. Exact thread 4902646800 repro: unchanged `plain "same "` + `bold " "` before Ruby("A"),
    //    with ` old` -> ` new` forcing word_diff under whiteSpace=false.
    let (_, doc_same) = compare_ruby_docs(
        "ruby-coalesced-same-keep-bold",
        build_para("same ", " ", &bold, " old"),
        build_para("same ", " ", &bold, " new"),
        json!({"whiteSpace": false}),
    );
    let p_same = doc_same.body[0].as_para().unwrap();
    assert_eq!(p_same.props_of_char(5).bold, Some(true), "second space must stay bold before review resolution");
    assert!(p_same.props_of_char(5).fmt_change.is_none(), "unchanged bold space must not record fmt_change");
    assert_eq!(resolve_para(&doc_same, "review.acceptAll").props_of_char(5).bold, Some(true), "Accept All must keep second space bold");
    assert_eq!(resolve_para(&doc_same, "review.rejectAll").props_of_char(5).bold, Some(true), "Reject All must keep second space bold");

    // 2. Formatting change on coalesced second space across all span-shape combinations:
    //    (multi -> multi: bold -> italic), (multi -> single: bold -> plain), (single -> multi: plain -> bold).
    for (tag, orig_sp_props, rev_sp_props, orig_bold, rev_bold, rev_italic) in [
        ("ruby-coalesced-same-bold-to-italic", &bold, &italic, Some(true), None, Some(true)),
        ("ruby-coalesced-same-bold-to-plain", &bold, &plain, Some(true), None, None),
        ("ruby-coalesced-same-plain-to-bold", &plain, &bold, None, Some(true), None),
    ] {
        let (_, doc_fc) = compare_ruby_docs(
            tag,
            build_para("same ", " ", orig_sp_props, " old"),
            build_para("same ", " ", rev_sp_props, " new"),
            json!({"whiteSpace": false, "formatting": true}),
        );
        let p_fc = doc_fc.body[0].as_para().unwrap();
        assert!(p_fc.props_of_char(5).fmt_change.is_some(), "{tag}: formatting change on second space must be recorded");
        assert!(p_fc.props_of_char(0).fmt_change.is_none(), "{tag}: unchanged word prefix must not carry fmt_change");
        let acc = resolve_para(&doc_fc, "review.acceptAll");
        assert_eq!(acc.props_of_char(5).bold, rev_bold, "{tag}: Accept All bold mismatch");
        assert_eq!(acc.props_of_char(5).italic, rev_italic, "{tag}: Accept All italic mismatch");
        let rej = resolve_para(&doc_fc, "review.rejectAll");
        assert_eq!(rej.props_of_char(5).bold, orig_bold, "{tag}: Reject All bold mismatch");
        assert_eq!(rej.props_of_char(5).italic, None, "{tag}: Reject All italic mismatch");
    }

    // 3. Different whitespace lengths on Same (`whiteSpace=false`) + multi-byte case change (`caseChanges=false`).
    let (_, doc_ws_len) = compare_ruby_docs(
        "ruby-coalesced-same-ws-len",
        build_para("same ", " ", &bold, " old"),
        build_para("same ", "  ", &italic, " new"),
        json!({"whiteSpace": false, "formatting": true}),
    );
    let acc_ws = resolve_para(&doc_ws_len, "review.acceptAll");
    assert_eq!(acc_ws.props_of_char(5).italic, Some(true));
    assert_eq!(acc_ws.props_of_char(6).italic, Some(true));
    let rej_ws = resolve_para(&doc_ws_len, "review.rejectAll");
    assert_eq!(rej_ws.props_of_char(5).bold, Some(true));
    assert_eq!(rej_ws.props_of_char(5).italic, None);
    assert_eq!(rej_ws.props_of_char(6).bold, None, "surplus whitespace has no original bold counterpart");
    assert_eq!(rej_ws.props_of_char(6).italic, Some(true), "Reject All retains the surplus space's revised formatting");
    let tracked_ws = doc_ws_len.body[0].as_para().unwrap();
    assert!(tracked_ws.props_of_char(5).fmt_change.is_some());
    let surplus = tracked_ws.props_of_char(6);
    assert!(surplus.fmt_change.is_none() && surplus.ins.is_none() && surplus.del.is_none());

    // Multi-byte case match (`\u{212A}` 3 bytes -> `k` 1 byte under `to_lowercase`) must stay in
    // DiffOp::Same without slicing on a non-char-boundary and preserve the bold second space.
    let (_, doc_case) = compare_ruby_docs(
        "ruby-coalesced-same-multibyte-case",
        build_para("\u{212A} ", " ", &bold, " old"),
        build_para("k ", " ", &bold, " new"),
        json!({"whiteSpace": false, "caseChanges": false}),
    );
    let p_case = doc_case.body[0].as_para().unwrap();
    assert!(p_case.props_of_char(0).ins.is_none() && p_case.props_of_char(0).del.is_none(), "Kelvin sign and 'k' must match as Same");
    assert_eq!(p_case.props_of_char(2).bold, Some(true), "second space after multi-byte case match must stay bold");

    // 4. Coalesced Del and Ins before Ruby preserve per-span formatting on Reject / Accept.
    let (_, doc_del) = compare_ruby_docs(
        "ruby-coalesced-del",
        build_para("gone ", " ", &bold, " tail"),
        build_para("", "", &plain, " tail"),
        json!({"whiteSpace": false}),
    );
    let rej_del = resolve_para(&doc_del, "review.rejectAll");
    assert_eq!(rej_del.props_of_char(0).bold, None);
    assert_eq!(rej_del.props_of_char(5).bold, Some(true), "Reject All must restore bold on deleted coalesced space");

    let (_, doc_ins) = compare_ruby_docs(
        "ruby-coalesced-ins",
        build_para("", "", &plain, " tail"),
        build_para("added ", " ", &bold, " tail"),
        json!({"whiteSpace": false}),
    );
    let acc_ins = resolve_para(&doc_ins, "review.acceptAll");
    assert_eq!(acc_ins.props_of_char(0).bold, None);
    assert_eq!(acc_ins.props_of_char(6).bold, Some(true), "Accept All must keep bold on inserted coalesced space");

    // 5. Linearity check: Same with N alternating bold/italic spaces before Ruby emits directly in O(N).
    let build_same_alt = |n: usize, suffix: &str| -> Paragraph {
        let mut p = Paragraph::new();
        p.text.push_str("same ");
        p.runs.push(wordcraft_doc::para::Run { len: 5, props: plain.clone() });
        for k in 0..n {
            p.text.push(' ');
            p.runs.push(wordcraft_doc::para::Run { len: 1, props: if k % 2 == 0 { bold.clone() } else { italic.clone() } });
        }
        p.text.push(wordcraft_doc::para::OBJ);
        p.objects.push(ruby.clone());
        p.text.push_str(suffix);
        p.runs.push(wordcraft_doc::para::Run { len: wordcraft_doc::para::OBJ.len_utf8() + suffix.len(), props: plain.clone() });
        p
    };
    let measure_same = |tag: &str, n: usize| -> (u64, Document) {
        let mut orig = Document::new();
        orig.body = vec![para_block(build_same_alt(n, " old"))];
        let mut rev = Document::new();
        rev.body = vec![para_block(build_same_alt(n, " new"))];
        let rev_path = save_temp_json(tag, &rev);
        let params = json!({"path": rev_path.to_string_lossy(), "whiteSpace": false, "level": "word"});
        let mut s = Session::new(orig);
        let steps = wordcraft_doc::work::count(|| {
            s.run("review.compare", &params).unwrap();
        });
        let _ = std::fs::remove_file(&rev_path);
        assert_all_revision_indices_valid(&s.doc);
        (steps, s.doc)
    };
    let (small_s, _) = measure_same("ruby-coalesced-same-alt-500", 500);
    let (big_s, big_sdoc) = measure_same("ruby-coalesced-same-alt-4000", 4_000);
    assert!(
        big_s <= small_s.saturating_mul(16).saturating_add(4_000),
        "Same 8x alternating spaces must scale linearly: N=500 took {small_s} steps, N=4000 took {big_s} steps"
    );
    let ps = big_sdoc.body[0].as_para().unwrap();
    let mut norm_s = ps.clone();
    norm_s.normalize();
    assert_eq!(ps.runs, norm_s.runs, "Same emitted runs must already be normalized");
    assert_eq!(ps.props_of_char(5).bold, Some(true));
    assert_eq!(ps.props_of_char(6).italic, Some(true));
}

/// #8137: SameTextEmit must align corresponding normalized text and whitespace characters across
/// UTF-8 byte-width changes (both core case folding like `\u{212A}` <-> `k` or `\u{0130}` <->
/// `i\u{0307}` and whitespace width changes like `\u{2003}` <-> ` `) in both directions without
/// inventing a formatting revision or dropping unchanged formatting on Reject All.
#[test]
fn compare_ruby_same_utf8_width_change_preserves_formatting_both_directions() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    let ruby = ruby_with_text("A", "read", false);

    let build_runs_before_ruby = |segs: &[(&str, &CharProps)], suffix: &str| -> Paragraph {
        let mut p = Paragraph::new();
        for &(text, props) in segs {
            let at = p.len();
            p.insert_text(at, text, props).unwrap();
        }
        let at = p.len();
        p.insert_object(at, ruby.clone(), &plain).unwrap();
        let at = p.len();
        p.insert_text(at, suffix, &plain).unwrap();
        p
    };

    let resolve_para = |doc: &Document, cmd: &str| -> Paragraph {
        let mut s = Session::new(doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&s.doc);
        s.doc.body[0].as_para().unwrap().clone()
    };

    // 1. Core UTF-8 width change before bold `x`: `\u{212A}x  ` <-> `kx  ` in both directions.
    for (tag, orig_first, rev_first) in [("ruby-same-kelvin-to-k-bold-x", "\u{212A}", "k"), ("ruby-same-k-to-kelvin-bold-x", "k", "\u{212A}")] {
        let (_, doc) = compare_ruby_docs(
            tag,
            build_runs_before_ruby(&[(orig_first, &plain), ("x", &bold), ("  ", &plain)], " old"),
            build_runs_before_ruby(&[(rev_first, &plain), ("x", &bold), ("  ", &plain)], " new"),
            json!({"whiteSpace": false, "caseChanges": false, "formatting": true}),
        );
        let x_off = rev_first.len();
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.props_of_char(x_off).bold, Some(true), "{tag}: x must stay bold");
        assert!(p.props_of_char(x_off).fmt_change.is_none(), "{tag}: unchanged bold x must not record spurious fmt_change");
        let acc = resolve_para(&doc, "review.acceptAll");
        assert_eq!(acc.props_of_char(x_off).bold, Some(true), "{tag}: Accept All must keep x bold");
        let rej = resolve_para(&doc, "review.rejectAll");
        assert_eq!(rej.props_of_char(x_off).bold, Some(true), "{tag}: Reject All must keep x bold");
    }

    // 2. Whitespace UTF-8 width change before bold space: `same\u{2003} ` <-> `same  ` in both directions.
    for (tag, orig_ws, rev_ws) in [("ruby-same-emspace-to-ascii-bold-ws", "\u{2003}", " "), ("ruby-same-ascii-to-emspace-bold-ws", " ", "\u{2003}")] {
        let (_, doc) = compare_ruby_docs(
            tag,
            build_runs_before_ruby(&[("same", &plain), (orig_ws, &plain), (" ", &bold)], " old"),
            build_runs_before_ruby(&[("same", &plain), (rev_ws, &plain), (" ", &bold)], " new"),
            json!({"whiteSpace": false, "caseChanges": false, "formatting": true}),
        );
        let sp_off = "same".len() + rev_ws.len();
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.props_of_char(sp_off).bold, Some(true), "{tag}: bold space must stay bold");
        assert!(p.props_of_char(sp_off).fmt_change.is_none(), "{tag}: unchanged bold space must not record spurious fmt_change");
        let acc = resolve_para(&doc, "review.acceptAll");
        assert_eq!(acc.props_of_char(sp_off).bold, Some(true), "{tag}: Accept All must keep bold space");
        let rej = resolve_para(&doc, "review.rejectAll");
        assert_eq!(rej.props_of_char(sp_off).bold, Some(true), "{tag}: Reject All must keep bold space");
    }

    // 3. Real formatting change after UTF-8 width change (bold -> italic) restores original bold on Reject All.
    let (_, doc_fc) = compare_ruby_docs(
        "ruby-same-kelvin-to-k-bold-to-italic-x",
        build_runs_before_ruby(&[("\u{212A}", &plain), ("x", &bold), ("  ", &plain)], " old"),
        build_runs_before_ruby(&[("k", &plain), ("x", &italic), ("  ", &plain)], " new"),
        json!({"whiteSpace": false, "caseChanges": false, "formatting": true}),
    );
    let p_fc = doc_fc.body[0].as_para().unwrap();
    assert!(p_fc.props_of_char(1).fmt_change.is_some(), "bold -> italic on x after Kelvin sign must record fmt_change");
    assert_eq!(resolve_para(&doc_fc, "review.acceptAll").props_of_char(1).italic, Some(true));
    assert_eq!(resolve_para(&doc_fc, "review.rejectAll").props_of_char(1).bold, Some(true));

    // 4. 1-to-many lowercase expansion (`\u{0130}` <-> `i\u{0307}`) before bold `x` in both directions.
    for (tag, orig_first, rev_first) in
        [("ruby-same-dotted-i-to-decomposed-bold-x", "\u{0130}", "i\u{0307}"), ("ruby-same-decomposed-to-dotted-i-bold-x", "i\u{0307}", "\u{0130}")]
    {
        let (_, doc) = compare_ruby_docs(
            tag,
            build_runs_before_ruby(&[(orig_first, &plain), ("x", &bold), ("  ", &plain)], " old"),
            build_runs_before_ruby(&[(rev_first, &plain), ("x", &bold), ("  ", &plain)], " new"),
            json!({"whiteSpace": false, "caseChanges": false, "formatting": true}),
        );
        let x_off = rev_first.len();
        let p = doc.body[0].as_para().unwrap();
        assert!(p.text.starts_with(&format!("{rev_first}x  ")), "{tag}: must not duplicate multi-char case-folded text");
        assert_eq!(p.props_of_char(x_off).bold, Some(true), "{tag}: x must stay bold");
        assert!(p.props_of_char(x_off).fmt_change.is_none(), "{tag}: unchanged bold x must not record fmt_change");
        assert_eq!(resolve_para(&doc, "review.acceptAll").props_of_char(x_off).bold, Some(true));
        assert_eq!(resolve_para(&doc, "review.rejectAll").props_of_char(x_off).bold, Some(true));
    }
}

/// #8137: a Ruby guide present on only one side must not make the other side's mixed-run
/// tokens look homogeneous: span tracking is enabled per paragraph, so when either side
/// tracks spans the other side must collect them too, or `Same` emission reads the
/// untracked side's first-run properties for the whole token and invents a formatting
/// revision on unchanged text.
#[test]
fn compare_ruby_guide_on_one_side_only_preserves_same_token_formatting() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let ruby = ruby_with_text("A", "read", false);

    let build = |guide: bool, suffix: &str| -> Paragraph {
        let mut p = Paragraph::with_text("a", plain.clone());
        let at = p.len();
        p.insert_text(at, "x", &bold).unwrap();
        let at = p.len();
        p.insert_text(at, suffix, &plain).unwrap();
        if guide {
            let at = p.len();
            p.insert_object(at, ruby.clone(), &plain).unwrap();
        }
        p
    };
    let resolve_para = |doc: &Document, cmd: &str| -> Paragraph {
        let mut s = Session::new(doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_all_revision_indices_valid(&s.doc);
        s.doc.body[0].as_para().unwrap().clone()
    };

    for (tag, orig_guide, rev_guide) in [("ruby-guide-original-only", true, false), ("ruby-guide-revised-only", false, true)] {
        let (_, doc) = compare_ruby_docs(tag, build(orig_guide, " old"), build(rev_guide, " new"), json!({"whiteSpace": false, "formatting": true}));
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.props_of_char(1).bold, Some(true), "{tag}: unchanged x must stay bold before review resolution");
        assert!(p.props_of_char(1).fmt_change.is_none(), "{tag}: unchanged x must not record a formatting revision");
        assert_eq!(resolve_para(&doc, "review.acceptAll").props_of_char(1).bold, Some(true), "{tag}: Accept All must keep x bold");
        assert_eq!(resolve_para(&doc, "review.rejectAll").props_of_char(1).bold, Some(true), "{tag}: Reject All must keep x bold");
    }
}

fn build_single_big_font_para(n: usize, suffix: &str, guide: bool) -> Paragraph {
    let font_props = CharProps { font: Some("F".repeat(8 * n)), ..CharProps::default() };
    let mut p = Paragraph::new();
    let text = format!("{}{suffix}", "x".repeat(n));
    p.text.push_str(&text);
    p.runs.push(wordcraft_doc::para::Run { len: text.len(), props: font_props });
    if guide {
        p.text.push(wordcraft_doc::para::OBJ);
        p.objects.push(ruby_with_text("A", "read", false));
        p.runs.push(wordcraft_doc::para::Run { len: wordcraft_doc::para::OBJ.len_utf8(), props: CharProps::default() });
    }
    p
}

fn build_alternating_runs_para(n: usize, suffix: &str, guide: bool) -> Paragraph {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    let mut p = Paragraph::new();
    for k in 0..n {
        p.text.push('x');
        p.runs.push(wordcraft_doc::para::Run { len: 1, props: if k % 2 == 0 { bold.clone() } else { plain.clone() } });
    }
    if !suffix.is_empty() {
        p.text.push_str(suffix);
        p.runs.push(wordcraft_doc::para::Run { len: suffix.len(), props: italic });
    }
    if guide {
        p.text.push(wordcraft_doc::para::OBJ);
        p.objects.push(ruby_with_text("A", "read", false));
        p.runs.push(wordcraft_doc::para::Run { len: wordcraft_doc::para::OBJ.len_utf8(), props: plain });
    }
    p
}

fn retained_font_bytes(doc: &Document) -> (usize, usize) {
    let mut run_bytes = 0usize;
    let mut old_fmt_bytes = 0usize;
    for b in &doc.body {
        if let Some(p) = b.as_para() {
            for r in &p.runs {
                run_bytes += r.props.font.as_deref().map_or(0, str::len);
                old_fmt_bytes += r.props.fmt_change.as_deref().and_then(|c| c.old.font.as_deref()).map_or(0, str::len);
            }
        }
    }
    (run_bytes, old_fmt_bytes)
}

fn try_compare_paras(tag: &str, orig_p: Paragraph, rev_p: Paragraph, opts: Value) -> (Result<Value, crate::CmdError>, Document, Document) {
    let mut orig = Document::new();
    orig.body = vec![para_block(orig_p)];
    let mut rev = Document::new();
    rev.body = vec![para_block(rev_p)];
    let rev_path = save_temp_json(tag, &rev);
    let mut params = opts;
    params.as_object_mut().unwrap().insert("path".into(), json!(rev_path.to_string_lossy()));
    let mut s = Session::new(orig.clone());
    let res = s.run("review.compare", &params);
    let _ = std::fs::remove_file(&rev_path);
    (res, s.doc, orig)
}

fn resolve_body_para(doc: &Document, cmd: &str) -> Paragraph {
    let mut s = Session::new(doc.clone());
    s.run(cmd, &json!({})).unwrap();
    assert_all_revision_indices_valid(&s.doc);
    s.doc.body[0].as_para().unwrap().clone()
}

/// #8137 fix2: scaling both run count N and property payload size (8N-byte font) on asymmetric
/// `Same` tokens preserves transitions below `MAX_COMPARE_FMT_BYTES` and fails explicitly before
/// materializing an oversized result above it, in BOTH directions (and on the equal-text path),
/// rolling the session back cleanly with no partial output.
#[test]
fn compare_ruby_asymmetric_same_token_bounds_retained_formatting_bytes() {
    use super::super::compare::MAX_COMPARE_FMT_BYTES;

    let cases = [
        ("asym-fmt-fwd-orig-guide", true, true),
        ("asym-fmt-fwd-rev-guide", true, false),
        ("asym-fmt-rev-orig-guide", false, true),
        ("asym-fmt-rev-rev-guide", false, false),
    ];

    // 1. Below budget (N=128 -> ~132 KB, N=256 -> ~526 KB, N=512 -> ~2.1 MB): succeeds in both
    //    directions, preserves every transition on Accept/Reject, and shares one Format revision id.
    for n in [128usize, 256usize, 512usize] {
        for (tag, orig_big, guide_on_orig) in cases {
            let case = format!("{tag}-below-{n}");
            let (orig_p, rev_p) = if orig_big {
                (build_single_big_font_para(n, " old", guide_on_orig), build_alternating_runs_para(n, " new", !guide_on_orig))
            } else {
                (build_alternating_runs_para(n, " old", guide_on_orig), build_single_big_font_para(n, " new", !guide_on_orig))
            };
            let (res, doc, _) =
                try_compare_paras(&case, orig_p, rev_p, json!({"whiteSpace": false, "caseChanges": true, "formatting": true, "level": "word"}));
            assert!(res.is_ok(), "{case}: below-budget compare must succeed: {res:?}");
            assert_all_revision_indices_valid(&doc);
            let (run_bytes, old_bytes) = retained_font_bytes(&doc);
            assert!(
                run_bytes + old_bytes <= MAX_COMPARE_FMT_BYTES,
                "{case}: retained bytes ({run_bytes}+{old_bytes}) exceed {MAX_COMPARE_FMT_BYTES}"
            );
            let p = doc.body[0].as_para().unwrap();
            let fmt_revs: std::collections::BTreeSet<u32> = p.runs.iter().filter_map(|r| r.props.fmt_change.as_deref().map(|c| c.rev)).collect();
            assert_eq!(fmt_revs.len(), 1, "{case}: all run formatting changes must share one revision id");
            let acc = resolve_body_para(&doc, "review.acceptAll");
            let rej = resolve_body_para(&doc, "review.rejectAll");
            let (alt, big) = if orig_big { (&acc, &rej) } else { (&rej, &acc) };
            assert_eq!(alt.props_of_char(0).bold, Some(true), "{case}: alternating endpoint preserves bold");
            assert_eq!(alt.props_of_char(1).bold, None, "{case}: alternating endpoint preserves plain");
            assert_eq!(big.props_of_char(0).font.as_deref().map(str::len), Some(8 * n), "{case}: big-font endpoint restores font");
            assert_eq!(big.props_of_char(n - 1).font.as_deref().map(str::len), Some(8 * n));
        }
    }

    // 2. Above budget (N=1024 -> ~8.4 MB unguarded, N=2048 -> ~33.6 MB): explicit failure + clean rollback.
    for n in [1024usize, 2048usize] {
        for (tag, orig_big, guide_on_orig) in cases {
            let case = format!("{tag}-over-{n}");
            let (orig_p, rev_p) = if orig_big {
                (build_single_big_font_para(n, " old", guide_on_orig), build_alternating_runs_para(n, " new", !guide_on_orig))
            } else {
                (build_alternating_runs_para(n, " old", guide_on_orig), build_single_big_font_para(n, " new", !guide_on_orig))
            };
            let (res, after_doc, before_doc) =
                try_compare_paras(&case, orig_p, rev_p, json!({"whiteSpace": false, "caseChanges": true, "formatting": true, "level": "word"}));
            assert!(
                matches!(res, Err(crate::CmdError::Failed(ref msg)) if msg.contains("retained formatting payload exceeds limit")),
                "{case}: oversized retained formatting must fail explicitly, got {res:?}"
            );
            assert_eq!(after_doc, before_doc, "{case}: failed compare must leave original session document untouched");
        }
    }

    // 3. Equal-text formatting diff (`compare_equal_text_formatting` path) is also bounded in both directions.
    for (tag, orig_big) in [("equal-text-over-fwd", true), ("equal-text-over-rev", false)] {
        let (orig_p, rev_p) = if orig_big {
            (build_single_big_font_para(1024, "", false), build_alternating_runs_para(1024, "", false))
        } else {
            (build_alternating_runs_para(1024, "", false), build_single_big_font_para(1024, "", false))
        };
        let (res, after_doc, before_doc) =
            try_compare_paras(tag, orig_p, rev_p, json!({"whiteSpace": false, "caseChanges": true, "formatting": true, "level": "word"}));
        assert!(
            matches!(res, Err(crate::CmdError::Failed(ref msg)) if msg.contains("retained formatting payload exceeds limit")),
            "{tag}: oversized equal-text formatting diff must fail explicitly, got {res:?}"
        );
        assert_eq!(after_doc, before_doc, "{tag}: failed equal-text compare must leave document untouched");
    }
}

/// #8137 fix2: with `formatting: false` and a document revised side, asymmetric `Same` tokens
/// never clone original properties per transition and never split a single-run revised word
/// across original transitions, succeeding even at large N with linear retained bytes.
#[test]
fn compare_ruby_asymmetric_same_token_formatting_disabled_avoids_cloning_original() {
    for n in [1024usize, 2048usize] {
        // Forward: orig has 8N-byte font + Ruby, rev has N alternating bold/plain runs.
        let (res_fwd, doc_fwd, _) = try_compare_paras(
            &format!("asym-fmt-off-fwd-{n}"),
            build_single_big_font_para(n, " old", true),
            build_alternating_runs_para(n, " new", false),
            json!({"whiteSpace": false, "caseChanges": true, "formatting": false, "level": "word"}),
        );
        assert!(res_fwd.is_ok(), "formatting=false forward N={n} must succeed: {res_fwd:?}");
        assert_all_revision_indices_valid(&doc_fwd);
        let (run_bytes_fwd, old_bytes_fwd) = retained_font_bytes(&doc_fwd);
        assert_eq!(old_bytes_fwd, 0, "formatting=false forward N={n}: must retain 0 old-font bytes");
        assert_eq!(run_bytes_fwd, 8 * n, "formatting=false forward N={n}: only the single deleted suffix run carries original font");
        let p_fwd = doc_fwd.body[0].as_para().unwrap();
        assert!(p_fwd.runs.iter().all(|r| r.props.fmt_change.is_none()), "formatting=false must not emit fmt_change");
        assert!(
            p_fwd.runs.iter().filter(|r| r.props.del.is_none() && r.props.ins.is_none()).all(|r| r.props.font.is_none()),
            "formatting=false forward N={n}: matched Same runs must not retain original font"
        );
        assert_eq!(p_fwd.props_of_char(0).bold, Some(true), "formatting=false preserves revised transitions");
        assert_eq!(p_fwd.props_of_char(1).bold, None);
        assert_eq!(p_fwd.props_of_char(n - 2).bold, Some(true));
        assert_eq!(p_fwd.props_of_char(n - 1).bold, None);

        // Reversed: orig has N alternating bold/plain runs, rev has 1 run with 8N-byte font + Ruby.
        let (res_rev, doc_rev, _) = try_compare_paras(
            &format!("asym-fmt-off-rev-{n}"),
            build_alternating_runs_para(n, " old", false),
            build_single_big_font_para(n, " new", true),
            json!({"whiteSpace": false, "caseChanges": true, "formatting": false, "level": "word"}),
        );
        assert!(res_rev.is_ok(), "formatting=false reversed N={n} must succeed: {res_rev:?}");
        assert_all_revision_indices_valid(&doc_rev);
        let (run_bytes_rev, old_bytes_rev) = retained_font_bytes(&doc_rev);
        assert_eq!(old_bytes_rev, 0, "formatting=false reversed N={n}: must retain 0 old-font bytes");
        assert!(
            run_bytes_rev <= 2 * 8 * n,
            "formatting=false reversed N={n}: revised font must not be amplified across original runs (retained {run_bytes_rev} bytes)"
        );
        let p_rev = doc_rev.body[0].as_para().unwrap();
        assert!(p_rev.runs.iter().all(|r| r.props.fmt_change.is_none()), "formatting=false reversed must not emit fmt_change");
        assert_eq!(p_rev.props_of_char(0).font.as_deref().map(str::len), Some(8 * n));
        assert_eq!(p_rev.props_of_char(n - 1).font.as_deref().map(str::len), Some(8 * n));
    }
}

fn build_one_space_asymmetric_para(word: &str, space_bold: bool, suffix: &str, guide: bool) -> Paragraph {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let mut p = Paragraph::with_text(word, plain.clone());
    let at = p.len();
    p.insert_text(at, " ", if space_bold { &bold } else { &plain }).unwrap();
    let at = p.len();
    p.insert_text(at, suffix, &plain).unwrap();
    if guide {
        let at = p.len();
        p.insert_object(at, ruby_with_text("A", "read", false), &plain).unwrap();
    }
    p
}

/// #8137: word-level primary one-space unsplit matrix covering asymmetric Ruby placement (guide
/// on either side) across all 8 `(whiteSpace, caseChanges, formatting)` flag combinations and
/// `P->B`, `B->P`, `B->B`, `P->P` style pairs (64 cases).
#[test]
fn compare_ruby_asymmetric_word_level_functional_matrix() {
    for (guide_on_orig, white_space, case_changes, formatting) in [true, false]
        .into_iter()
        .flat_map(|g| [false, true].into_iter().map(move |w| (g, w)))
        .flat_map(|(g, w)| [false, true].into_iter().map(move |c| (g, w, c)))
        .flat_map(|(g, w, c)| [false, true].into_iter().map(move |f| (g, w, c, f)))
    {
        for (orig_bold, rev_bold) in [(false, true), (true, false), (true, true), (false, false)] {
            let tag = format!("mat-g{guide_on_orig}-w{white_space}-c{case_changes}-f{formatting}-o{orig_bold}-r{rev_bold}");
            let (_, doc) = compare_ruby_docs(
                &tag,
                build_one_space_asymmetric_para("same", orig_bold, "old", guide_on_orig),
                build_one_space_asymmetric_para("same", rev_bold, "new", !guide_on_orig),
                json!({"whiteSpace": white_space, "caseChanges": case_changes, "formatting": formatting, "level": "word"}),
            );
            let p = doc.body[0].as_para().unwrap();
            let acc = resolve_body_para(&doc, "review.acceptAll");
            let rej = resolve_body_para(&doc, "review.rejectAll");

            assert_eq!(acc.plain_text(), if guide_on_orig { "same new" } else { "same newA" }, "{tag}: Accept text");
            assert_eq!(rej.plain_text(), if guide_on_orig { "same oldA" } else { "same old" }, "{tag}: Reject text");
            assert_eq!(acc.objects.len(), usize::from(!guide_on_orig), "{tag}: Accept guide count");
            assert_eq!(rej.objects.len(), usize::from(guide_on_orig), "{tag}: Reject guide count");

            let sp_off = "same".len();
            let expected_fmt_mark = !white_space && formatting && orig_bold != rev_bold;
            assert_eq!(p.props_of_char(sp_off).fmt_change.is_some(), expected_fmt_mark, "{tag}: formatting mark on target space");
            let expected_acc_bold = (!white_space && rev_bold).then_some(true);
            let expected_rej_bold = (!white_space && if formatting { orig_bold } else { rev_bold }).then_some(true);
            assert_eq!(acc.props_of_char(sp_off).bold, expected_acc_bold, "{tag}: Accept space bold");
            assert_eq!(rej.props_of_char(sp_off).bold, expected_rej_bold, "{tag}: Reject space bold");
        }
    }
}

/// #8137: asymmetric Ruby controls for case variation ("same" vs "SAME"), boundary-adjacent
/// guide replacement (Del+Ins), and thread 4902646800's two-space construction.
#[test]
fn compare_ruby_asymmetric_word_level_controls_and_thread_4902646800() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let ruby = ruby_with_text("A", "read", false);

    // 1. Case variation ("same" vs "SAME") across guide placements and option combinations.
    for (guide_on_orig, case_changes, formatting) in [true, false]
        .into_iter()
        .flat_map(|g| [false, true].into_iter().map(move |c| (g, c)))
        .flat_map(|(g, c)| [false, true].into_iter().map(move |f| (g, c, f)))
    {
        let tag = format!("mat-case-g{guide_on_orig}-c{case_changes}-f{formatting}");
        let (_, doc) = compare_ruby_docs(
            &tag,
            build_one_space_asymmetric_para("same", false, "old", guide_on_orig),
            build_one_space_asymmetric_para("SAME", true, "new", !guide_on_orig),
            json!({"whiteSpace": false, "caseChanges": case_changes, "formatting": formatting, "level": "word"}),
        );
        let acc = resolve_body_para(&doc, "review.acceptAll");
        let rej = resolve_body_para(&doc, "review.rejectAll");
        assert!(acc.plain_text().starts_with("SAME new"), "{tag}: Accept spelling");
        let expected_rej = if case_changes { "same old" } else { "SAME old" };
        assert!(rej.plain_text().starts_with(expected_rej), "{tag}: Reject spelling");
    }

    // 2. Guide immediately after the space makes boundary keys differ (Del + Ins), so each
    //    endpoint keeps its own space style even with `formatting: false`.
    let build_adj = |space_bold: bool, suffix: &str, guide: bool| -> Paragraph {
        let mut p = Paragraph::with_text("same", plain.clone());
        let at = p.len();
        p.insert_text(at, " ", if space_bold { &bold } else { &plain }).unwrap();
        if guide {
            let at = p.len();
            p.insert_object(at, ruby.clone(), &plain).unwrap();
        }
        let at = p.len();
        p.insert_text(at, suffix, &plain).unwrap();
        p
    };
    for (tag, orig_guide) in [("mat-adj-orig-guide", true), ("mat-adj-rev-guide", false)] {
        let (_, doc) = compare_ruby_docs(
            tag,
            build_adj(false, "old", orig_guide),
            build_adj(true, "new", !orig_guide),
            json!({"whiteSpace": false, "formatting": false, "level": "word"}),
        );
        assert_eq!(resolve_body_para(&doc, "review.acceptAll").props_of_char(4).bold, Some(true), "{tag}: Accept keeps revised bold space");
        assert_eq!(resolve_body_para(&doc, "review.rejectAll").props_of_char(4).bold, None, "{tag}: Reject keeps original plain space");
    }

    // 3. Thread 4902646800's construction: plain "same " + bold " " + Ruby(A, read) + " old"/" new"
    //    retains the bold second space with no fmt_change before resolution and at both endpoints.
    let build_4902646800 = |suffix: &str| -> Paragraph {
        let mut p = Paragraph::with_text("same ", plain.clone());
        let at = p.len();
        p.insert_text(at, " ", &bold).unwrap();
        let at = p.len();
        p.insert_object(at, ruby.clone(), &plain).unwrap();
        let at = p.len();
        p.insert_text(at, suffix, &plain).unwrap();
        p
    };
    for (tag, a_suf, b_suf) in [("thread-4902646800-fwd", " old", " new"), ("thread-4902646800-rev", " new", " old")] {
        let (_, doc) = compare_ruby_docs(tag, build_4902646800(a_suf), build_4902646800(b_suf), json!({"whiteSpace": false, "formatting": true}));
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.props_of_char(5).bold, Some(true), "{tag}: bold second space before resolution");
        assert!(p.props_of_char(5).fmt_change.is_none(), "{tag}: no spurious fmt_change on unchanged bold second space");
        assert_eq!(resolve_body_para(&doc, "review.acceptAll").props_of_char(5).bold, Some(true), "{tag}: Accept All keeps bold second space");
        assert_eq!(resolve_body_para(&doc, "review.rejectAll").props_of_char(5).bold, Some(true), "{tag}: Reject All keeps bold second space");
    }
}

fn build_equal_text_alternating_para(
    text: &str,
    even_props: &CharProps,
    odd_props: &CharProps,
    first_even_override: Option<&CharProps>,
) -> Paragraph {
    let mut p = Paragraph::new();
    p.text.push_str(text);
    for (idx, _) in text.as_bytes().iter().enumerate() {
        let props = if idx == 0 {
            first_even_override.unwrap_or(even_props).clone()
        } else if idx % 2 == 0 {
            even_props.clone()
        } else {
            odd_props.clone()
        };
        p.runs.push(wordcraft_doc::para::Run { len: 1, props });
    }
    p
}

fn build_equal_text_single_run_para(text: &str, props: &CharProps) -> Paragraph {
    let mut p = Paragraph::new();
    p.text.push_str(text);
    p.runs.push(wordcraft_doc::para::Run { len: text.len(), props: props.clone() });
    p
}

fn retained_link_bytes(doc: &Document) -> (usize, usize) {
    let mut run_bytes = 0usize;
    let mut old_fmt_bytes = 0usize;
    for b in &doc.body {
        if let Some(p) = b.as_para() {
            for r in &p.runs {
                run_bytes += r.props.link.as_deref().map_or(0, str::len);
                old_fmt_bytes += r.props.fmt_change.as_deref().and_then(|c| c.old.link.as_deref()).map_or(0, str::len);
            }
        }
    }
    (run_bytes, old_fmt_bytes)
}

/// #8137 fix3: equal-text formatting comparison must charge EVERY resulting post-split output run
/// (including unchanged gaps and tails of a split revised run and untouched runs in the modified
/// paragraph) plus `PropChange<CharProps>` old-formatting payloads before materializing.
#[test]
fn compare_equal_text_split_run_preflight_charges_unchanged_pieces_and_links() {
    let text = "xxxxxx a";
    assert_eq!(text.len(), 8);
    let bold_only = CharProps { bold: Some(true), ..CharProps::default() };
    let plain_big_font = CharProps { font: Some("F".repeat(900_000)), ..CharProps::default() };
    let opts = json!({"whiteSpace": false, "caseChanges": true, "formatting": true, "level": "word"});

    // 1. Astra review blocking construction: eight 1-byte alternating runs (even = bold/no-font,
    //    odd = plain/900KB font) vs one 8-byte plain/900KB-font run, in BOTH directions.
    //    Forward would retain 8 * 900KB = 7.2MB direct font bytes across split pieces; swapped
    //    would retain 4 * 900KB direct + 4 * 900KB old = 7.2MB. Both exceed the 4 MiB cap and
    //    must fail explicitly with the session document unchanged.
    for (tag, orig_p, rev_p) in [
        (
            "equal-text-split-900k-font-fwd",
            build_equal_text_alternating_para(text, &bold_only, &plain_big_font, None),
            build_equal_text_single_run_para(text, &plain_big_font),
        ),
        (
            "equal-text-split-900k-font-rev",
            build_equal_text_single_run_para(text, &plain_big_font),
            build_equal_text_alternating_para(text, &bold_only, &plain_big_font, None),
        ),
    ] {
        let (res, after_doc, before_doc) = try_compare_paras(tag, orig_p, rev_p, opts.clone());
        assert!(
            matches!(res, Err(crate::CmdError::Failed(ref msg)) if msg.contains("retained formatting payload exceeds limit")),
            "{tag}: split-run equal-text compare exceeding cap must fail explicitly, got {res:?}"
        );
        assert_eq!(after_doc, before_doc, "{tag}: failed equal-text compare must leave session document unchanged");
    }

    // 2. Formatting disabled on the same 900KB construction does not split or emit fmt_change.
    for (tag, orig_p, rev_p) in [
        (
            "equal-text-split-900k-font-off-fwd",
            build_equal_text_alternating_para(text, &bold_only, &plain_big_font, None),
            build_equal_text_single_run_para(text, &plain_big_font),
        ),
        (
            "equal-text-split-900k-font-off-rev",
            build_equal_text_single_run_para(text, &plain_big_font),
            build_equal_text_alternating_para(text, &bold_only, &plain_big_font, None),
        ),
    ] {
        let (res, doc, _) =
            try_compare_paras(tag, orig_p, rev_p, json!({"whiteSpace": false, "caseChanges": true, "formatting": false, "level": "word"}));
        assert!(res.is_ok(), "{tag}: formatting=false equal-text compare must succeed: {res:?}");
        let p = doc.body[0].as_para().unwrap();
        assert!(p.runs.iter().all(|r| r.props.fmt_change.is_none()), "{tag}: formatting=false must not record fmt_change");
    }

    // 3. Astra review hyperlink variant: no fonts, alternating bold/plain vs one 900KB hyperlink.
    //    Forward splits the revised hyperlink run into 8 pieces (7.2MB direct link bytes -> fails).
    //    Swapped puts the link on the original, where CharProps::formatting() drops links, so the
    //    result retains 0 link bytes and succeeds cleanly.
    let plain = CharProps::default();
    let link_prefix = "https://example.invalid/";
    let big_link = CharProps { link: Some(format!("{link_prefix}{}", "a".repeat(900_000 - link_prefix.len()))), ..CharProps::default() };
    let (res_link_fwd, after_link_fwd, before_link_fwd) = try_compare_paras(
        "equal-text-split-900k-link-fwd",
        build_equal_text_alternating_para(text, &bold_only, &plain, None),
        build_equal_text_single_run_para(text, &big_link),
        opts.clone(),
    );
    assert!(
        matches!(res_link_fwd, Err(crate::CmdError::Failed(ref msg)) if msg.contains("retained formatting payload exceeds limit")),
        "equal-text-split-900k-link-fwd: splitting a 900KB hyperlink into 8 pieces must fail explicitly, got {res_link_fwd:?}"
    );
    assert_eq!(after_link_fwd, before_link_fwd, "equal-text-split-900k-link-fwd: failed compare must leave session document unchanged");

    let (res_link_rev, doc_link_rev, _) = try_compare_paras(
        "equal-text-split-900k-link-rev",
        build_equal_text_single_run_para(text, &big_link),
        build_equal_text_alternating_para(text, &bold_only, &plain, None),
        opts.clone(),
    );
    assert!(res_link_rev.is_ok(), "equal-text-split-900k-link-rev: link on original is stripped from fmt_change and must succeed: {res_link_rev:?}");
    assert_all_revision_indices_valid(&doc_link_rev);
    assert_eq!(retained_link_bytes(&doc_link_rev), (0, 0), "equal-text-split-900k-link-rev: result must retain zero link bytes");
    let p_link_rev = doc_link_rev.body[0].as_para().unwrap();
    assert_eq!(p_link_rev.runs.iter().filter(|r| r.props.fmt_change.is_some()).count(), 4);
    assert_eq!(resolve_body_para(&doc_link_rev, "review.acceptAll").props_of_char(0).bold, Some(true));
    assert_eq!(resolve_body_para(&doc_link_rev, "review.rejectAll").props_of_char(0).bold, None);

    // 4. Single middle change splitting one revised run into leading gap + changed middle +
    //    trailing tail (3 * 1.5MB = 4.5MB > 4 MiB) must fail explicitly and roll back.
    let font_1_5m = CharProps { font: Some("F".repeat(1_500_000)), ..CharProps::default() };
    let mut orig_mid = Paragraph::new();
    orig_mid.text.push_str("abc");
    orig_mid.runs.push(wordcraft_doc::para::Run { len: 1, props: font_1_5m.clone() });
    orig_mid.runs.push(wordcraft_doc::para::Run { len: 1, props: bold_only });
    orig_mid.runs.push(wordcraft_doc::para::Run { len: 1, props: font_1_5m.clone() });
    let rev_mid = build_equal_text_single_run_para("abc", &font_1_5m);
    let (res_mid, after_mid, before_mid) = try_compare_paras("equal-text-split-gap-and-tail", orig_mid, rev_mid, opts);
    assert!(
        matches!(res_mid, Err(crate::CmdError::Failed(ref msg)) if msg.contains("retained formatting payload exceeds limit")),
        "equal-text-split-gap-and-tail: 3-piece split exceeding cap must fail explicitly, got {res_mid:?}"
    );
    assert_eq!(after_mid, before_mid, "equal-text-split-gap-and-tail: failed compare must leave session document unchanged");
}

#[test]
fn compare_equal_text_charges_nested_formatting_changes() {
    let make_doc = |font_char: &str| {
        let old_font = CharProps { font: Some(font_char.repeat(4_500_000)), ..CharProps::default() };
        let old = CharProps { fmt_change: PropChange::boxed(1, old_font), ..CharProps::default() };
        let props = CharProps { fmt_change: PropChange::boxed(0, old), ..CharProps::default() };
        let mut doc = Document::new();
        doc.body = vec![para_block(build_equal_text_single_run_para("same text", &props))];
        doc.revisions = source_revisions(2);
        doc
    };
    // The revised side's history is stripped, so each document needs a nested record when it is the original.
    let a = make_doc("A");
    let b = make_doc("B");
    for (tag, original, revised) in [("nested-formatting-fwd", &a, &b), ("nested-formatting-rev", &b, &a)] {
        let path = save_temp_json(tag, revised);
        let before = std::fs::read(&path).unwrap();
        let mut session = Session::new(original.clone());
        let res = session.run("review.compare", &json!({"path": path.to_string_lossy(), "formatting": true}));
        let after = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert!(
            matches!(res, Err(crate::CmdError::Failed(ref msg)) if msg.contains("retained formatting payload exceeds limit")),
            "{tag}: an oversized nested font must fail explicitly, got {res:?}"
        );
        assert_eq!(&session.doc, original, "{tag}: original document changed");
        assert!(after == before, "{tag}: revised file changed");
    }
}

/// #8137 fix3: equal-text split-run accounting boundary — succeeds at exactly
/// `MAX_COMPARE_FMT_BYTES` and fails explicitly with rollback at `MAX_COMPARE_FMT_BYTES + 1` in
/// both directions.
#[test]
fn compare_equal_text_split_run_exact_budget_boundary() {
    use super::super::compare::MAX_COMPARE_FMT_BYTES;

    let text = "xxxxxx a";
    let pc_size = std::mem::size_of::<wordcraft_doc::props::PropChange<CharProps>>();
    let remaining_for_fonts = MAX_COMPARE_FMT_BYTES - 4 * pc_size;
    let exact_font_len = remaining_for_fonts / 8;
    let rem = remaining_for_fonts % 8;

    let bold_only = CharProps { bold: Some(true), ..CharProps::default() };
    let bold_rem = if rem > 0 { CharProps { bold: Some(true), font: Some("r".repeat(rem)), ..CharProps::default() } } else { bold_only.clone() };
    let bold_plus_one = CharProps { bold: Some(true), font: Some("r".repeat(rem + 1)), ..CharProps::default() };
    let plain_exact_font = CharProps { font: Some("F".repeat(exact_font_len)), ..CharProps::default() };
    let opts = json!({"whiteSpace": false, "caseChanges": true, "formatting": true, "level": "word"});

    // 1. Exactly at MAX_COMPARE_FMT_BYTES: succeeds in both directions, retains exact expected
    //    bytes (no more than MAX_COMPARE_FMT_BYTES), and preserves every transition on Accept/Reject.
    for (tag, fwd) in [("equal-text-boundary-exact-fwd", true), ("equal-text-boundary-exact-rev", false)] {
        let alt = build_equal_text_alternating_para(text, &bold_only, &plain_exact_font, Some(&bold_rem));
        let single = build_equal_text_single_run_para(text, &plain_exact_font);
        let (orig_p, rev_p) = if fwd { (alt, single) } else { (single, alt) };
        let (res, doc, _) = try_compare_paras(tag, orig_p, rev_p, opts.clone());
        assert!(res.is_ok(), "{tag}: compare at exact limit {MAX_COMPARE_FMT_BYTES} must succeed: {res:?}");
        assert_all_revision_indices_valid(&doc);
        let p = doc.body[0].as_para().unwrap();
        assert_eq!(p.runs.len(), 8, "{tag}: alternating equal-text result must have 8 runs");
        assert_eq!(p.runs.iter().filter(|r| r.props.fmt_change.is_some()).count(), 4, "{tag}: 4 even runs must carry fmt_change");
        let (run_bytes, old_bytes) = retained_font_bytes(&doc);
        if fwd {
            assert_eq!(run_bytes, 8 * exact_font_len, "{tag}: forward retains 8 copies of revised font");
            assert_eq!(old_bytes, rem, "{tag}: forward retains remainder in old font");
        } else {
            assert_eq!(run_bytes, 4 * exact_font_len + rem, "{tag}: reverse retains 4 odd direct fonts + remainder");
            assert_eq!(old_bytes, 4 * exact_font_len, "{tag}: reverse retains 4 even old fonts");
        }
        assert_eq!(run_bytes + old_bytes + 4 * pc_size, MAX_COMPARE_FMT_BYTES, "{tag}: retained formatting bytes must hit the exact budget");
        let acc = resolve_body_para(&doc, "review.acceptAll");
        let rej = resolve_body_para(&doc, "review.rejectAll");
        let (alt_end, single_end) = if fwd { (&rej, &acc) } else { (&acc, &rej) };
        for off in 0..8 {
            assert_eq!(alt_end.props_of_char(off).bold, (off % 2 == 0).then_some(true), "{tag}: alternating endpoint bold at {off}");
            assert_eq!(single_end.props_of_char(off).bold, None, "{tag}: single-run endpoint plain at {off}");
            assert_eq!(single_end.props_of_char(off).font.as_deref().map(str::len), Some(exact_font_len), "{tag}: single-run endpoint font at {off}");
        }
    }

    // 2. MAX_COMPARE_FMT_BYTES + 1 byte: fails explicitly and leaves session document untouched
    //    in both directions.
    for (tag, fwd) in [("equal-text-boundary-over1-fwd", true), ("equal-text-boundary-over1-rev", false)] {
        let alt = build_equal_text_alternating_para(text, &bold_only, &plain_exact_font, Some(&bold_plus_one));
        let single = build_equal_text_single_run_para(text, &plain_exact_font);
        let (orig_p, rev_p) = if fwd { (alt, single) } else { (single, alt) };
        let (res, after_doc, before_doc) = try_compare_paras(tag, orig_p, rev_p, opts.clone());
        assert!(
            matches!(res, Err(crate::CmdError::Failed(ref msg)) if msg.contains("retained formatting payload exceeds limit")),
            "{tag}: compare at MAX_COMPARE_FMT_BYTES + 1 must fail explicitly, got {res:?}"
        );
        assert_eq!(after_doc, before_doc, "{tag}: failed boundary compare must leave session document unchanged");
    }
}

/// #8137: when `SameTextEmit` aligns a revised leading or trailing whitespace slice that has no
/// original plain-text counterpart (an empty original whitespace range), it must not fall back to
/// an adjacent styled letter and fabricate a format revision that applies that letter's formatting
/// to the added space on Reject All.
#[test]
fn compare_same_unmatched_whitespace_does_not_fabricate_format_revision() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    let ruby_lead_sp = ruby_with_text(" A", "read", false);
    let ruby_plain = ruby_with_text("A", "read", false);
    let opts = json!({"whiteSpace": false, "formatting": true, "level": "word"});

    let build_before_ruby = |segs: &[(&str, &CharProps)], ruby: &InlineObject, suffix: &str| -> Paragraph {
        let mut p = Paragraph::new();
        for &(text, props) in segs {
            let at = p.len();
            p.insert_text(at, text, props).unwrap();
        }
        let at = p.len();
        p.insert_object(at, ruby.clone(), &plain).unwrap();
        let at = p.len();
        p.insert_text(at, suffix, &plain).unwrap();
        p
    };

    // 1. Trailing space added before a space-leading Ruby base after a styled final original
    //    letter, with no formatting change anywhere in the document (both whole-word bold and
    //    final-letter-only bold, and with a styled revised space).
    let no_fmt_cases: [(&str, Vec<(&str, &CharProps)>, Vec<(&str, &CharProps)>, Option<bool>); 3] = [
        ("same-unmatched-trail-bold-word", vec![("same", &bold)], vec![("same", &bold), (" ", &plain)], None),
        ("same-unmatched-trail-styled-final-letter", vec![("sam", &plain), ("e", &bold)], vec![("sam", &plain), ("e", &bold), (" ", &plain)], None),
        ("same-unmatched-trail-styled-new-space", vec![("same", &bold)], vec![("same", &bold), (" ", &italic)], Some(true)),
    ];
    for (tag, orig_segs, rev_segs, exp_italic) in no_fmt_cases {
        let (_, doc) = compare_ruby_docs(
            tag,
            build_before_ruby(&orig_segs, &ruby_lead_sp, " old"),
            build_before_ruby(&rev_segs, &ruby_lead_sp, " new"),
            opts.clone(),
        );
        let p = doc.body[0].as_para().unwrap();
        let acc = resolve_body_para(&doc, "review.acceptAll");
        let rej = resolve_body_para(&doc, "review.rejectAll");
        assert_eq!(rej.props_of_char(4).bold, None, "{tag}: Reject All space must not acquire final letter bold");
        assert_eq!(rej.props_of_char(4).italic, exp_italic, "{tag}: Reject All space keeps revised italic");
        assert_eq!(rej.props_of_char(3).bold, Some(true), "{tag}: Reject All preserves final letter bold");
        assert_eq!(acc.props_of_char(4).bold, None, "{tag}: Accept All space must not be bold");
        assert_eq!(acc.props_of_char(4).italic, exp_italic, "{tag}: Accept All space italic");
        assert!(p.props_of_char(4).fmt_change.is_none(), "{tag}: unmatched trailing space must not record fmt_change");
        assert!(
            !doc.revisions.iter().any(|r| r.kind == wordcraft_doc::RevisionKind::Format),
            "{tag}: must not materialize a Format revision when no formatting changed"
        );
    }

    // 2. Real formatting change on the final original letter (`bold` -> `plain`) alongside an
    //    added plain trailing space: Reject All restores bold on `'e'` only, never on `' '`.
    let (_, doc_real_fc) = compare_ruby_docs(
        "same-unmatched-trail-letter-fmt-change",
        build_before_ruby(&[("sam", &plain), ("e", &bold)], &ruby_lead_sp, " old"),
        build_before_ruby(&[("same ", &plain)], &ruby_lead_sp, " new"),
        opts.clone(),
    );
    let p_fc = doc_real_fc.body[0].as_para().unwrap();
    assert!(p_fc.props_of_char(3).fmt_change.is_some(), "real bold -> plain change on 'e' must record fmt_change");
    assert!(p_fc.props_of_char(4).fmt_change.is_none(), "unmatched trailing space must not inherit 'e' fmt_change");
    let acc_fc = resolve_body_para(&doc_real_fc, "review.acceptAll");
    let rej_fc = resolve_body_para(&doc_real_fc, "review.rejectAll");
    assert_eq!(acc_fc.props_of_char(3).bold, None, "Accept All keeps 'e' plain");
    assert_eq!(acc_fc.props_of_char(4).bold, None, "Accept All keeps trailing space plain");
    assert_eq!(rej_fc.props_of_char(3).bold, Some(true), "Reject All restores bold on 'e'");
    assert_eq!(rej_fc.props_of_char(4).bold, None, "Reject All must not make added trailing space bold");

    // 3. End-of-paragraph trailing space after a bold word with a Ruby earlier in the paragraph.
    let build_end = |prefix: &str, segs: &[(&str, &CharProps)]| -> Paragraph {
        let mut p = Paragraph::with_text(prefix, plain.clone());
        let at = p.len();
        p.insert_object(at, ruby_plain.clone(), &plain).unwrap();
        let at = p.len();
        p.insert_text(at, " ", &plain).unwrap();
        for &(text, props) in segs {
            let at = p.len();
            p.insert_text(at, text, props).unwrap();
        }
        p
    };
    let (_, doc_end) = compare_ruby_docs(
        "same-unmatched-trail-para-end",
        build_end("old ", &[("same", &bold)]),
        build_end("new ", &[("same", &bold), (" ", &plain)]),
        opts.clone(),
    );
    let p_end = doc_end.body[0].as_para().unwrap();
    assert!(p_end.props_of_char(p_end.text.len() - 1).fmt_change.is_none(), "para-end added space must not record fmt_change");
    assert!(!doc_end.revisions.iter().any(|r| r.kind == wordcraft_doc::RevisionKind::Format), "para-end case must not create Format revision");
    let rej_end = resolve_body_para(&doc_end, "review.rejectAll");
    assert_eq!(rej_end.props_of_char(rej_end.text.len() - 1).bold, None, "Reject All must not make para-end added space bold");
    assert_eq!(rej_end.props_of_char(rej_end.text.len() - 2).bold, Some(true), "Reject All keeps bold on 'e'");

    // 4. Added leading whitespace before a styled first original letter (empty `lead_a`).
    let (_, doc_lead) = compare_ruby_docs(
        "same-unmatched-lead-before-bold",
        build_before_ruby(&[("s", &bold), ("ame ", &plain)], &ruby_plain, " old"),
        build_before_ruby(&[("\t", &plain), ("s", &bold), ("ame ", &plain)], &ruby_plain, " new"),
        opts,
    );
    let p_lead = doc_lead.body[0].as_para().unwrap();
    assert!(p_lead.props_of_char(0).fmt_change.is_none(), "unmatched leading tab must not record fmt_change");
    assert!(!doc_lead.revisions.iter().any(|r| r.kind == wordcraft_doc::RevisionKind::Format), "leading tab case must not create Format revision");
    let acc_lead = resolve_body_para(&doc_lead, "review.acceptAll");
    let rej_lead = resolve_body_para(&doc_lead, "review.rejectAll");
    assert_eq!(acc_lead.props_of_char(0).bold, None, "Accept All keeps leading tab plain");
    assert_eq!(rej_lead.props_of_char(0).bold, None, "Reject All must not make unmatched leading tab bold");
    assert_eq!(rej_lead.props_of_char(1).bold, Some(true), "Reject All preserves bold on 's'");
}

struct UnmatchedWsOffsets {
    ws_char: &'static str,
    tracked_letters: std::ops::Range<usize>,
    tracked_ws: usize,
    resolved_letters: std::ops::Range<usize>,
    resolved_ws: usize,
}

fn assert_single_run_unmatched_ws_case(tag: &str, orig: Paragraph, rev: Paragraph, off: UnmatchedWsOffsets) {
    let opts = json!({"whiteSpace": false, "formatting": true, "level": "word"});
    let (_, doc) = compare_ruby_docs(tag, orig, rev, opts);
    let p = doc.body[0].as_para().unwrap();
    let acc = resolve_body_para(&doc, "review.acceptAll");
    let rej = resolve_body_para(&doc, "review.rejectAll");
    let ws_len = off.ws_char.len();
    assert_eq!(&p.text[off.tracked_letters.clone()], "same", "{tag}: matched letters in tracked para");
    assert_eq!(&p.text[off.tracked_ws..off.tracked_ws + ws_len], off.ws_char, "{tag}: unmatched whitespace in tracked para");
    assert!(p.props_of_char(off.tracked_ws).fmt_change.is_none(), "{tag}: added whitespace must not record fmt_change");
    for i in off.tracked_letters {
        assert!(p.props_of_char(i).fmt_change.is_some(), "{tag}: letter at {i} must record real bold -> plain fmt_change");
    }
    assert_eq!(&acc.text[off.resolved_ws..off.resolved_ws + ws_len], off.ws_char, "{tag}: Accept All keeps whitespace");
    assert_eq!(acc.props_of_char(off.resolved_ws).bold, None, "{tag}: Accept All keeps whitespace plain");
    assert_eq!(&rej.text[off.resolved_ws..off.resolved_ws + ws_len], off.ws_char, "{tag}: Reject All keeps whitespace");
    assert_eq!(rej.props_of_char(off.resolved_ws).bold, None, "{tag}: Reject All must not bold unmatched whitespace");
    for i in off.resolved_letters {
        assert_eq!(acc.props_of_char(i).bold, None, "{tag}: Accept All keeps letter at {i} plain");
        assert_eq!(rej.props_of_char(i).bold, Some(true), "{tag}: Reject All restores bold on letter at {i}");
    }
}

/// #8137 round 2: when BOTH matched tokens in `word_diff`'s `DiffOp::Same` are single-run (empty
/// span vectors — either with Ruby span tracking enabled on homogeneous runs or without Ruby at
/// all), an unmatched leading or trailing whitespace edge must still route through alignment so
/// no format revision is fabricated and no original formatting is borrowed for the added space.
#[test]
fn compare_same_single_run_unmatched_whitespace_does_not_fabricate_format_revision() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let ruby_lead_sp = ruby_with_text(" A", "read", false);

    let build_before_ruby = |text: &str, props: &CharProps, suffix: &str| -> Paragraph {
        let mut p = Paragraph::with_text(text, props.clone());
        let at = p.len();
        p.insert_object(at, ruby_lead_sp.clone(), &plain).unwrap();
        let at = p.len();
        p.insert_text(at, suffix, &plain).unwrap();
        p
    };

    // (a) Ruby with single-run bold `"same"` revised to single-run plain `"same "` (trailing space).
    assert_single_run_unmatched_ws_case(
        "same-single-run-ruby-trail-space",
        build_before_ruby("same", &bold, " old"),
        build_before_ruby("same ", &plain, " new"),
        UnmatchedWsOffsets { ws_char: " ", tracked_letters: 0..4, tracked_ws: 4, resolved_letters: 0..4, resolved_ws: 4 },
    );

    // (b) Ruby with single-run bold `"same"` revised to single-run plain `"\tsame"` (leading tab).
    assert_single_run_unmatched_ws_case(
        "same-single-run-ruby-lead-tab",
        build_before_ruby("same", &bold, " old"),
        build_before_ruby("\tsame", &plain, " new"),
        UnmatchedWsOffsets { ws_char: "\t", tracked_letters: 1..5, tracked_ws: 0, resolved_letters: 1..5, resolved_ws: 0 },
    );

    // (c) No Ruby: plain `"old "` + bold `"same"` revised to plain `"new same "`.
    let mut orig_c = Paragraph::with_text("old ", plain.clone());
    let at = orig_c.len();
    orig_c.insert_text(at, "same", &bold).unwrap();
    let rev_c = Paragraph::with_text("new same ", plain.clone());
    assert_single_run_unmatched_ws_case(
        "same-single-run-no-ruby-trail-space",
        orig_c.clone(),
        rev_c,
        UnmatchedWsOffsets { ws_char: " ", tracked_letters: 8..12, tracked_ws: 12, resolved_letters: 4..8, resolved_ws: 8 },
    );

    // Plain-text revised side without Ruby: matched letters keep original bold, but the added
    // trailing space must not borrow bold from the original word.
    for (tag, fmt_flag) in [("plain-revised-fmt-on", true), ("plain-revised-fmt-off", false)] {
        let mut orig_doc = Document::new();
        orig_doc.body = vec![para_block(orig_c.clone())];
        let mut s = Session::new(orig_doc);
        s.run("review.compare", &json!({"text": "new same ", "whiteSpace": false, "formatting": fmt_flag, "level": "word"})).unwrap();
        assert_all_revision_indices_valid(&s.doc);
        let p = s.doc.body[0].as_para().unwrap();
        assert_eq!(p.text, "old new same ", "{tag}: tracked text");
        for off in 8..12 {
            assert_eq!(p.props_of_char(off).bold, Some(true), "{tag}: matched letter at {off} keeps original bold");
            assert!(p.props_of_char(off).fmt_change.is_none(), "{tag}: plain revised does not record fmt_change");
        }
        assert_eq!(p.props_of_char(12).bold, None, "{tag}: unmatched trailing space must not borrow original bold");
        assert!(p.props_of_char(12).fmt_change.is_none(), "{tag}: unmatched trailing space must not record fmt_change");
    }
}

fn formatting_ranges(p: &Paragraph) -> Vec<std::ops::Range<usize>> {
    p.run_ranges().filter_map(|(range, props)| props.fmt_change.as_ref().map(|_| range)).collect()
}

#[test]
fn compare_ignored_whitespace_preserves_surplus_in_single_run_and_span_tokens() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let italic = CharProps { italic: Some(true), ..CharProps::default() };
    for (position, old_suffix, new_suffix, leading, surplus, ranges) in [
        ("leading", "same", "same", "\t", 0, vec![1..7, 15..19]),
        ("trailing", "same", "same ", "", 18, vec![0..6, 14..18]),
        ("interior-extra", "same\tend", "same\t\tend", "", 19, vec![0..6, 14..19, 20..23]),
        ("interior-before-space", "same end", "same\t end", "", 18, vec![0..6, 14..18, 19..23]),
        ("interior-doubled", "same end", "same  end", "", 19, vec![0..6, 14..19, 20..23]),
    ] {
        let original = Paragraph::with_text(&format!("start old {old_suffix}"), bold.clone());
        let revised_text = format!("{leading}start new {new_suffix}");
        let revised_surplus = if leading.is_empty() { surplus - "old ".len() } else { surplus };
        let tracked_text = format!("{leading}start old new {new_suffix}");
        let rejected_text = format!("{leading}start old {new_suffix}");
        let old_edit = leading.len() + "start ".len();
        for span_carrying in [false, true] {
            let revised = if span_carrying {
                // The surplus character creates a run boundary inside the matched token,
                // and its nondefault style makes any loss of that span observable.
                let mut p = Paragraph::with_text(&revised_text[..revised_surplus], plain.clone());
                p.insert_text(revised_surplus, &revised_text[revised_surplus..revised_surplus + 1], &italic).unwrap();
                p.insert_text(revised_surplus + 1, &revised_text[revised_surplus + 1..], &plain).unwrap();
                p
            } else {
                Paragraph::with_text(&revised_text, plain.clone())
            };
            for formatting in [false, true] {
                let tag = format!("{position}-span-{span_carrying}-formatting-{formatting}");
                let (_, doc) = compare_ruby_docs(
                    &tag,
                    original.clone(),
                    revised.clone(),
                    json!({"whiteSpace": false, "formatting": formatting, "level": "word"}),
                );
                let tracked = doc.body[0].as_para().unwrap();
                assert_eq!(tracked.text, tracked_text, "{tag}");
                assert_eq!(formatting_ranges(tracked), if formatting { ranges.as_slice() } else { &[] }, "{tag}");
                let surplus_props = tracked.props_of_char(surplus);
                assert!(surplus_props.ins.is_none() && surplus_props.del.is_none(), "{tag}: surplus must be untracked");
                for (cmd, expected) in [("review.acceptAll", &revised_text), ("review.rejectAll", &rejected_text)] {
                    let resolved = resolve_body_para(&doc, cmd);
                    assert_eq!(&resolved.text, expected, "{tag}: {cmd}");
                    for off in 0..resolved.len() {
                        let props = resolved.props_of_char(off);
                        let rejecting = cmd == "review.rejectAll";
                        let restored_bold = rejecting && off != revised_surplus && (formatting || (old_edit..old_edit + 4).contains(&off));
                        assert_eq!(props.bold, restored_bold.then_some(true), "{tag}: {cmd}, byte {off}");
                        assert_eq!(props.italic, (span_carrying && off == revised_surplus).then_some(true), "{tag}: {cmd}, byte {off}");
                        assert!(props.fmt_change.is_none(), "{tag}: {cmd} must clear the snapshot");
                    }
                }
            }
        }
    }
}

#[test]
fn compare_ignored_whitespace_records_real_format_change_on_matched_space() {
    let plain = CharProps::default();
    let bold = CharProps { bold: Some(true), ..CharProps::default() };
    let mut original = Paragraph::with_text("same", plain.clone());
    original.insert_text(4, " ", &bold).unwrap();
    original.insert_text(5, "old", &plain).unwrap();
    for formatting in [false, true] {
        let (_, doc) = compare_ruby_docs(
            "matched-space-formatting",
            original.clone(),
            Paragraph::with_text("same new", plain.clone()),
            json!({"whiteSpace": false, "formatting": formatting, "level": "word"}),
        );
        let tracked = doc.body[0].as_para().unwrap();
        assert_eq!(tracked.text, "same oldnew");
        let matched_range = 4..5;
        assert_eq!(formatting_ranges(tracked), if formatting { std::slice::from_ref(&matched_range) } else { &[] });
        let accepted = resolve_body_para(&doc, "review.acceptAll");
        assert_eq!(accepted.text, "same new");
        assert_eq!(accepted.props_of_char(4).bold, None);
        let rejected = resolve_body_para(&doc, "review.rejectAll");
        assert_eq!(rejected.text, "same old");
        assert_eq!(rejected.props_of_char(4).bold, formatting.then_some(true));
    }
}

#[test]
fn compare_ignored_whitespace_formatting_work_is_linear_with_large_fonts() {
    for (tag, old_unit, new_unit) in [("tabs", "x\t", "x\t\t"), ("tabs-and-space", "x\t ", "x\t\t ")] {
        let measure = |n: usize| {
            let build = |prefix: &str, unit: &str| {
                let mut doc = Document::new();
                // Independently owned equal N-byte names: comparing by value costs N steps.
                let props = CharProps { font: Some("f".repeat(n)), ..CharProps::default() };
                doc.body = vec![para_block(Paragraph::with_text(&format!("{prefix}{}", unit.repeat(n)), props))];
                doc
            };
            let rev_path = save_temp_json(tag, &build("start new ", new_unit));
            let params = json!({"path": rev_path.to_string_lossy(), "whiteSpace": false, "formatting": true, "level": "word"});
            let mut session = Session::new(build("start old ", old_unit));
            let steps = wordcraft_doc::work::count(|| {
                session.run("review.compare", &params).unwrap();
            });
            let _ = std::fs::remove_file(&rev_path);
            assert_all_revision_indices_valid(&session.doc);
            let tracked = session.doc.body[0].as_para().unwrap();
            assert_eq!(tracked.text, format!("start old new {}", new_unit.repeat(n)));
            assert!(formatting_ranges(tracked).is_empty());
            (steps, tracked.runs.len())
        };
        let (small, small_runs) = measure(4_096);
        let (large, large_runs) = measure(8_192);
        eprintln!("{tag}: N=4096: {small} steps; N=8192: {large} steps; {large_runs} output runs");
        assert_eq!(small_runs, large_runs, "{tag}: output runs should coalesce");
        assert!(small > 0 && large * 2 <= small * 5, "{tag}: {small} -> {large} steps when doubling input");
    }
}
