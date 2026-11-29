//! Regression tests for #8049: Compare strips source revision records carried inside inline-object
//! annotation properties (Ruby guides, content-control run properties, grouped children, and
//! table/row/cell control wrappers) and ignores them during object equality checks.

use wordcraft_doc::control::{ContentControl, ControlKind, ControlWrap};
use wordcraft_doc::para::{GroupChild, RubyAlign, ShapeKind};
use wordcraft_doc::props::PropChange;
use wordcraft_doc::{PartKind, Revision, Table};

use super::*;

/// Collects every revision index in `doc` that is out of bounds for `doc.revisions` across runs,
/// paragraph marks, paragraph/section/table/row/cell properties, inline-object annotation
/// properties (including Ruby guides, content controls, and grouped children), table/row/cell
/// control wrappers, parts (notes, text boxes, headers/footers…), glossary blocks, and styles.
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
    for (gi, bb) in doc.glossary.iter().enumerate() {
        check_blocks(&bb.blocks, &format!("glossary[{gi}]"), &mut bad);
    }
    if let Some(ch) = doc.last_section.fmt_change.as_deref() {
        check_rev(ch.rev, "last_section.fmt_change", &mut bad);
    }
    for st in &doc.styles.styles {
        if let Some(ch) = st.para_change.as_deref() {
            check_rev(ch.rev, &format!("style({}).para_change", st.id), &mut bad);
        }
        if let Some(ch) = st.chr_change.as_deref() {
            check_rev(ch.rev, &format!("style({}).chr_change", st.id), &mut bad);
        }
        check_char(&st.chr, &format!("style({}).chr", st.id), limit, &mut bad);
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

    // Direction 3: genuine visible difference on annotation (not bold -> bold + foreign record)
    // is still detected as a change and never leaks the foreign revision index.
    let mut orig_plain_ruby = Document::new();
    orig_plain_ruby.body = vec![para_block(ruby_para(ruby_guide(false, (None, None, None))))];
    let rev_bold_path = save_temp_json("m2-diff-ruby", &rev);
    let mut s3 = Session::new(orig_plain_ruby);
    let r3 = s3.run("review.compare", &json!({"path": rev_bold_path.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&rev_bold_path);

    assert!(r3["changes"].as_u64().unwrap() >= 1, "a real visible Ruby formatting difference still counts");
    assert_all_revision_indices_valid(&s3.doc);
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
