//! #10967 slice 1: byte-identical duplicate records are one source. A package whose repeated
//! names are all exact twin groups reports as the package that holds each record once, plus the
//! identity finding (`PKG-DUP-ENTRY`) and one note. A record that differs in any byte is not a
//! twin and keeps the path it always took.
//!
//! Admission is a conservative sufficient condition (`package.rs`, "Exact twins"): a package that
//! does not meet it takes the base path byte for byte. What the base path reports for those
//! packages is pinned by the external oracle, which compares against the archived base build
//! (`log/oracle.py`); these tests pin the admitted side and that a package outside the scope is not
//! admitted. Each test below that stays outside the scope says so.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use serde_json::Value;
use wordcraft_validate::{Report, Severity, validate_bytes};

const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn json(report: &Report) -> Value {
    serde_json::to_value(report).expect("serialize report")
}

fn edge(id: &str, kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{id}" Type="{R}/{kind}" Target="{target}"/>"#)
}

fn identity(name: &str) -> Value {
    serde_json::json!({
        "rule": "PKG-DUP-ENTRY", "severity": "Error", "evidence": "ByConstruction", "part": null,
        "message": format!("the entry {name} appears more than once in the archive"),
    })
}

fn twin_note(name: &str) -> String {
    format!("duplicate records for {name}: both records were examined and are byte-identical")
}

/// `d` with one more record that repeats `name` byte for byte, at the end or at the front.
fn with_twin(d: &Doc, name: &str, front: bool) -> Vec<u8> {
    let mut d = Doc { entries: d.entries.clone() };
    let mut alias = name.to_string();
    alias.replace_range(0..1, "~");
    let bytes = d.get(name).to_vec();
    if front {
        d.entries.insert(0, (alias.clone(), bytes));
    } else {
        d.entries.push((alias.clone(), bytes));
    }
    replace_all(&d.build(), alias.as_bytes(), name.as_bytes())
}

// ---- The generator: every record of every calibration archive, twinned in three places ----------

struct Rec {
    central: Vec<u8>,
    /// Local header, name, extra field, payload and any data descriptor.
    local: Vec<u8>,
}

fn u16_at(b: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([b[at], b[at + 1]]))
}
fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

/// Split a plain archive (no prefix, no ZIP64, no archive comment) into its records.
fn split(zip: &[u8]) -> Option<(Vec<Rec>, Vec<usize>)> {
    let eocd = zip.len().checked_sub(22).filter(|at| zip[*at..].starts_with(&0x0605_4b50u32.to_le_bytes()))?;
    let (total, cd_start) = (u16_at(zip, eocd + 10), u32_at(zip, eocd + 16));
    let mut centrals = Vec::new();
    let mut at = cd_start;
    for _ in 0..total {
        if !zip.get(at..)?.starts_with(&0x0201_4b50u32.to_le_bytes()) {
            return None;
        }
        let len = 46 + u16_at(zip, at + 28) + u16_at(zip, at + 30) + u16_at(zip, at + 32);
        let central = zip.get(at..at + len)?.to_vec();
        if u32_at(&central, 42) == 0xFFFF_FFFF {
            return None;
        }
        centrals.push(central);
        at += len;
    }
    let mut offsets: Vec<usize> = centrals.iter().map(|c| u32_at(c, 42)).collect();
    offsets.sort_unstable();
    if offsets.first() != Some(&0) || offsets.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    let recs = centrals
        .into_iter()
        .map(|central| {
            let start = u32_at(&central, 42);
            let end = offsets.iter().copied().find(|o| *o > start).unwrap_or(cd_start);
            Rec { local: zip[start..end].to_vec(), central }
        })
        .collect();
    Some((recs, vec![]))
}

fn assemble(recs: &[&Rec]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for r in recs {
        let mut c = r.central.clone();
        c[42..46].copy_from_slice(&u32::try_from(out.len()).unwrap().to_le_bytes());
        out.extend(&r.local);
        central.extend(c);
    }
    let (start, size) = (u32::try_from(out.len()).unwrap(), u32::try_from(central.len()).unwrap());
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    let count = u16::try_from(recs.len()).unwrap();
    for v in [0, 0, count, count] {
        out.extend(v.to_le_bytes());
    }
    out.extend(size.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn sorted(v: &Value, key: &str) -> Vec<String> {
    let mut items: Vec<String> = v[key].as_array().unwrap().iter().map(Value::to_string).collect();
    items.sort();
    items
}

/// A seed whose own directory the validator cannot establish has no provable duplicate.
fn directory_unproven(report: &Value) -> bool {
    report["coverage_notes"].as_array().unwrap().iter().filter_map(Value::as_str).any(|n| {
        n.contains("entry identities are unknown") || n.contains("could not be parsed") || n.contains("directory identities could not be established")
    })
}

fn rec_name(rec: &Rec) -> String {
    String::from_utf8_lossy(&rec.central[46..46 + u16_at(&rec.central, 28)]).trim_start_matches('/').to_string()
}

/// The singleton a twin group of `recs[k]` collapses to: every record that is not repeated, in
/// order, then the repeated one (the singleton ordering rule, `package.rs`).
fn canonical(recs: &[Rec], k: usize) -> Vec<&Rec> {
    recs.iter().enumerate().filter(|(i, _)| *i != k).map(|(_, r)| r).chain([&recs[k]]).collect()
}

/// The twin of `recs[k]` in every placement: beside it, at the end, at the front, and in the middle.
fn placements(recs: &[Rec], k: usize) -> Vec<Vec<&Rec>> {
    let all: Vec<&Rec> = recs.iter().collect();
    let rec = &recs[k];
    vec![
        [&all[..=k], &[rec], &all[k + 1..]].concat(),
        [&all[..], &[rec]].concat(),
        [&[rec], &all[..]].concat(),
        [&all[..recs.len() / 2], &[rec], &all[recs.len() / 2..]].concat(),
    ]
}

/// P1-P3 for the twin of `recs[k]`: the same report wherever the copy sits, equal to its singleton's
/// plus the identity finding. Returns the placement reports, or `None` when the package is outside
/// the admitted scope (no placement is admitted; the base path is the oracle's to check).
fn check_twin(label: &str, recs: &[Rec], k: usize) -> Option<Vec<Value>> {
    let name = rec_name(&recs[k]);
    let reports: Vec<Value> = placements(recs, k).iter().map(|p| json(&validate_bytes(&assemble(p)))).collect();
    let admitted: Vec<bool> = reports.iter().map(|r| has_note(r, "byte-identical")).collect();
    if admitted.iter().all(|a| !a) {
        return None;
    }
    assert!(admitted.iter().all(|a| *a), "{label} record {k} {name}: admission depends on where the copy sits: {admitted:?}");
    let single = json(&validate_bytes(&assemble(&canonical(recs, k))));
    // P1: the whole serialized report is the same wherever the twin sits.
    for (i, report) in reports.iter().enumerate().skip(1) {
        assert_eq!(&reports[0], report, "{label} record {k} {name}: placement 0 vs {i}");
    }
    // P2/P3: the singleton's findings plus the identity finding, nothing lost and nothing added.
    let twin = &reports[0];
    let mut want = sorted(&single, "findings");
    want.push(identity(&name).to_string());
    want.sort();
    assert_eq!(sorted(twin, "findings"), want, "{label} record {k} {name}");
    assert_eq!(twin["checks_run"], single["checks_run"], "{label} record {k} {name}: checks_run");
    let mut notes = sorted(&single, "coverage_notes");
    notes.push(Value::from(twin_note(&name)).to_string());
    notes.sort();
    assert_eq!(sorted(twin, "coverage_notes"), notes, "{label} record {k} {name}: notes");
    assert_eq!(twin["verdict"], "Fail", "{label} record {k} {name}");
    Some(reports)
}

/// P1-P3 on one seed archive; returns the number of twin cases checked.
fn check_seed(label: &str, zip: &[u8]) -> usize {
    let Some((recs, _)) = split(zip) else { return 0 };
    let names: Vec<String> = recs.iter().map(rec_name).collect();
    if names.iter().any(|n| names.iter().filter(|m| *m == n).count() > 1) {
        return 0; // not a singleton archive
    }
    let all: Vec<&Rec> = recs.iter().collect();
    let single = json(&validate_bytes(&assemble(&all)));
    if directory_unproven(&single) || single["verdict"] == "Incomplete" && single["checks_run"].as_array().unwrap().is_empty() {
        return 0;
    }
    let mut cases = 0;
    for k in 0..recs.len() {
        let canonical = json(&validate_bytes(&assemble(&canonical(&recs, k))));
        if directory_unproven(&canonical) {
            continue;
        }
        cases += check_twin(label, &recs, k).map_or(0, |reports| reports.len());
    }
    cases
}

#[test]
fn every_record_of_every_calibration_archive_twins_cleanly() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration");
    let mut seeds: Vec<_> = std::fs::read_dir(&dir).expect("calibration dir").map(|e| e.unwrap().path()).collect();
    if let Some(extra) = std::env::var_os("WORDCRAFT_TWIN_SEEDS") {
        seeds.extend(std::fs::read_dir(extra).expect("seed dir").map(|e| e.unwrap().path()));
    }
    seeds.retain(|p| p.extension().is_some_and(|e| e == "docx"));
    seeds.sort();
    let (mut archives, mut cases) = (0, 0);
    for path in &seeds {
        let bytes = std::fs::read(path).unwrap();
        // The harness itself must not change a singleton: rebuilding it keeps its report.
        if let Some((recs, _)) = split(&bytes) {
            let all: Vec<&Rec> = recs.iter().collect();
            assert_eq!(json(&validate_bytes(&assemble(&all))), json(&validate_bytes(&bytes)), "{path:?}: rebuild");
        }
        let n = check_seed(&path.display().to_string(), &bytes);
        archives += usize::from(n > 0);
        cases += n;
    }
    assert!(archives >= 15 && cases >= 200, "generator reached {archives} archives and {cases} admitted cases");
}

// ---- The B set: full reports against independently written expected files ----------------------

/// The singleton archive of an arm, the name its twin repeats, and its file stem.
fn arms() -> Vec<(&'static str, Doc, &'static str)> {
    let manifest = Doc::minimal();
    let rels = Doc::minimal();
    let mut media = Doc::minimal();
    media.set("[Content_Types].xml", content_types_xml(&[], &[("/word/aux.xml", "image/png")]));
    media.set("word/aux.xml", b"<x/>".to_vec());
    media.set_doc_rels(&edge("z", "image", "aux.xml"));
    let mut settings = Doc::minimal();
    settings.add_linked("word/settings.xml", CT_SETTINGS, format!(r#"<w:settings {NS}/>"#));
    // Past the 20,000-entry cap: the singleton fills the cap and the twin is the 20,001st raw record.
    let mut entry_cap = Doc { entries: media.entries.clone() };
    for i in 0..19_995 {
        entry_cap.entries.push((format!("pad{i}/"), Vec::new()));
    }
    let mut header = Doc::minimal();
    header.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="z"/></w:sectPr>"#);
    header.add_with_override("word/im.raw", "application/octet-stream", b"abc".to_vec());
    header.add_with_override("word/hd.xml", CT_HEADER, format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    header.set_doc_rels(&edge("z", "header", "hd.xml"));
    let mut content_part = Doc::minimal();
    content_part.set_document(r#"<w:p><w:r><w:contentPart r:id="z"/></w:r></w:p>"#);
    content_part.add_with_override("word/im.raw", "application/xml", b"abc".to_vec());
    content_part.add_with_override("word/hd.xml", "text/xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    content_part.set_doc_rels(&edge("z", "customXml", "hd.xml"));
    for d in [&mut header, &mut content_part] {
        for i in 0..19_994 {
            d.entries.push((format!("pad{i}/"), Vec::new()));
        }
    }
    vec![
        ("manifest", manifest, "[Content_Types].xml"),
        ("relationships", rels, "word/_rels/document.xml.rels"),
        ("media", media, "word/_rels/document.xml.rels"),
        ("settings", settings, "word/settings.xml"),
        ("entry_cap", entry_cap, "[Content_Types].xml"),
        ("raw_cap_header", header, "word/_rels/document.xml.rels"),
        ("raw_cap_contentpart", content_part, "word/_rels/document.xml.rels"),
    ]
}

fn expected(stem: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/data/exact_twins/{stem}.json"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))).expect("expected file is JSON")
}

/// The arms inside the admitted scope (R at most 19,999): one expected file each, the singleton
/// plus the identity finding, wherever the twin sits.
const IN_SCOPE: [&str; 4] = ["manifest", "relationships", "media", "settings"];

#[test]
fn exact_twin_arms_report_as_the_singleton_plus_identity() {
    for (stem, doc, name) in arms().into_iter().filter(|(s, _, _)| IN_SCOPE.contains(s)) {
        let want = expected(stem);
        let (after, front) = (with_twin(&doc, name, false), with_twin(&doc, name, true));
        assert_eq!(json(&validate_bytes(&after)), want, "{stem}: twin at the end");
        assert_eq!(json(&validate_bytes(&front)), want, "{stem}: twin at the front");
    }
}

/// The arms outside the scope (R = 20,001, past the cap) take the base path, which depends on where
/// the twin sits. Each placement has its own expected file, produced by the archived base build
/// (`fad5d0021`, the merge-base) on exactly that archive and never by this tree.
#[test]
fn arms_past_the_cap_report_what_base_reports_for_each_placement() {
    for (stem, doc, name) in arms().into_iter().filter(|(s, _, _)| !IN_SCOPE.contains(s)) {
        assert_ne!(expected(&format!("{stem}_end")), expected(&format!("{stem}_front")), "{stem}: base is placement dependent here");
        assert_eq!(json(&validate_bytes(&with_twin(&doc, name, false))), expected(&format!("{stem}_end")), "{stem}: twin at the end");
        assert_eq!(json(&validate_bytes(&with_twin(&doc, name, true))), expected(&format!("{stem}_front")), "{stem}: twin at the front");
    }
}

// ---- The count boundary (C1) ---------------------------------------------------------------------

/// A package of `raw` raw records: the minimal package, directories, and one twin of the main part.
fn with_raw_records(raw: usize) -> Vec<u8> {
    let doc = Doc::minimal();
    let mut d = Doc { entries: doc.entries.clone() };
    for i in 0..raw - d.entries.len() - 1 {
        d.entries.push((format!("pad{i}/"), Vec::new()));
    }
    with_twin(&d, "word/document.xml", false)
}

fn admitted(bytes: &[u8]) -> bool {
    has_note(&json(&validate_bytes(bytes)), "byte-identical")
}

#[test]
fn the_count_boundary_is_one_record_inside_the_cap() {
    // R = 19,998 and 19,999 are inside (R <= cap - 1); R = 20,000 is not, though the reader holds
    // 19,999 keys and no record is cut off.
    assert!(admitted(&with_raw_records(19_998)));
    assert!(admitted(&with_raw_records(19_999)));
    assert!(!admitted(&with_raw_records(20_000)));
    assert!(!admitted(&with_raw_records(20_001)));
}

#[test]
fn exact_twin_past_the_entry_cap_is_outside_the_admitted_scope() {
    // The twin is raw record 20,001. Under the narrowed contract the package keeps the base path:
    // it is not collapsed and no note says its records are one source. (Base's own reports for this
    // archive, per placement, are `arms_past_the_cap_report_what_base_reports_for_each_placement`.)
    let (_, doc, name) = arms().into_iter().find(|(s, _, _)| *s == "raw_cap_header").unwrap();
    let report = validate_bytes(&with_twin(&doc, name, false));
    assert!(report.coverage_notes.iter().all(|n| !n.contains("byte-identical")), "{:?}", report.coverage_notes);
    assert!(report.coverage_notes.iter().any(|n| n.contains("more than the 20000 examined")), "{:?}", report.coverage_notes);
}

#[test]
fn disputed_record_past_the_entry_cap_is_not_collapsed() {
    // The same package as `entry_cap`, but the repeated record differs by one byte.
    let (_, doc, name) = arms().into_iter().find(|(s, _, _)| *s == "entry_cap").unwrap();
    let mut d = Doc { entries: doc.entries.clone() };
    let mut alias = name.to_string();
    alias.replace_range(0..1, "~");
    d.entries.push((alias.clone(), [d.get(name).to_vec(), b" ".to_vec()].concat()));
    let report = validate_bytes(&replace_all(&d.build(), alias.as_bytes(), name.as_bytes()));
    assert!(report.coverage_notes.iter().all(|n| !n.contains("byte-identical")), "{:?}", report.coverage_notes);
}

// ---- Behaviour the pre-existing pins used to hold for exact twins -------------------------------

#[test]
fn exact_twin_notes_say_every_record_was_examined() {
    let doc = Doc::minimal();
    let two = validate_bytes(&with_twin(&doc, "word/document.xml", false));
    assert!(two.coverage_notes.contains(&twin_note("word/document.xml")), "{:?}", two.coverage_notes);
    assert!(two.coverage_notes.iter().all(|n| !n.contains("not examined")), "{:?}", two.coverage_notes);
    // A third record of the same bytes: the note counts all of them, and the identity is reported once.
    let mut d = Doc { entries: doc.entries.clone() };
    for alias in ["~ord/document.xml", "!ord/document.xml"] {
        d.entries.push((alias.to_string(), doc.get("word/document.xml").to_vec()));
    }
    let three = validate_bytes(&replace_all(
        &replace_all(&d.build(), b"~ord/document.xml", b"word/document.xml"),
        b"!ord/document.xml",
        b"word/document.xml",
    ));
    assert!(three.coverage_notes.iter().any(|n| n.contains("all 3 records were examined and are byte-identical")), "{:?}", three.coverage_notes);
    assert_eq!(three.findings.iter().filter(|f| f.rule == "PKG-DUP-ENTRY").count(), 1);
}

#[test]
fn exact_twin_owner_is_uniquely_resolved() {
    let header_xml = format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#);
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let build = |header2: String| {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
        doc.set("word/header2.xml", header2);
        let rels = String::from_utf8(rels_xml("")).unwrap().replacen("?>", &format!("?>\n{attlist}\n"), 1);
        doc.set("word/_rels/header1.xml.rels", rels);
        validate_bytes(&replace_all(&doc.build(), b"word/header2.xml", b"word/header1.xml"))
    };
    let exact = build(header_xml.clone());
    let disputed = build(format!("{header_xml} "));
    let grade = |r: &Report| r.findings.iter().find(|f| f.rule == "XML-DOCTYPE").map(|f| f.severity);
    // Two copies of the same bytes are one owner; two different ones are an ambiguous owner, and an
    // ambiguous owner grades lower.
    assert_eq!((grade(&exact), grade(&disputed)), (Some(Severity::Error), Some(Severity::Warning)));
}

#[test]
fn exact_directory_twins_report_only_the_identity() {
    let mut d = Doc::minimal();
    d.entries.push(("word/x/".to_string(), Vec::new()));
    let single = validate_bytes(&d.build());
    let twin = validate_bytes(&with_twin(&d, "word/x/", false));
    assert_eq!(twin.findings.len(), single.findings.len() + 1, "{twin:?}");
    assert!(twin.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
}

// ---- The singleton ordering rule (fix round 1) --------------------------------------------------
//
// An exact-twin package is validated as one archive that holds every name once: the names no
// record repeats, in reader order, then the repeated names in ascending order. Where a copy sits
// never changes that archive.

fn recs_of(entries: Vec<(String, Vec<u8>)>) -> Vec<Rec> {
    split(&Doc { entries }.build()).expect("plain archive").0
}

fn index_of(recs: &[Rec], name: &str) -> usize {
    recs.iter().position(|r| rec_name(r) == name).unwrap_or_else(|| panic!("{name}"))
}

/// `Doc::minimal()` followed by a second spelling of the manifest, which declares nothing.
fn minimal_and_lowercase_manifest() -> Vec<(String, Vec<u8>)> {
    let mut entries = Doc::minimal().entries;
    entries.push(("[content_types].xml".to_string(), b"<Types/>".to_vec()));
    entries
}

#[test]
fn the_two_manifest_spellings_are_outside_the_admitted_scope() {
    // C7: two reader keys equal after slash trim and ASCII case fold make the report's first-match
    // lookups order dependent. The package takes the base path wherever the copy sits, so a copy is
    // never admitted next to them. (Base's reports for these archives are pinned by the oracle's G-1
    // fixture; the same-as-base equality is `package_with_case_equal_keys_keeps_the_base_path` in
    // the unit tests.)
    let recs = recs_of(minimal_and_lowercase_manifest());
    for name in ["[Content_Types].xml", "[content_types].xml"] {
        assert!(check_twin("two spellings", &recs, index_of(&recs, name)).is_none(), "{name}");
    }
}

#[test]
fn a_copy_of_a_repeated_part_never_changes_the_singleton() {
    // The copy at the end, at the front, beside the original and in the middle are one archive's
    // twins: all report as the singleton plus the identity finding.
    let recs = recs_of(Doc::minimal().entries);
    for name in ["word/document.xml", "_rels/.rels", "word/_rels/document.xml.rels"] {
        assert!(check_twin("minimal", &recs, index_of(&recs, name)).is_some(), "{name}");
    }
}

#[test]
fn the_same_record_sequence_has_one_singleton() {
    // L,M,L is a tail copy added to L,M and a front copy added to M,L. It is one archive, so it has
    // one singleton: M,L, the repeated name after the unrepeated ones.
    let recs = recs_of(Doc::minimal().entries);
    let k = index_of(&recs, "word/document.xml");
    let lower = &recs[k];
    let rest: Vec<&Rec> = recs.iter().filter(|r| r.central != lower.central).collect();
    let sequence: Vec<&Rec> = [&[lower], &rest[..], &[lower]].concat();
    let report = json(&validate_bytes(&assemble(&sequence)));
    let mut want = sorted(&json(&validate_bytes(&assemble(&canonical(&recs, k)))), "findings");
    want.push(identity("word/document.xml").to_string());
    want.sort();
    assert_eq!(sorted(&report, "findings"), want);
}

#[test]
fn a_copy_of_the_last_part_keeps_the_cap_inside_the_scope_at_5000_parts() {
    // 5,000 undeclared parts fill the per-rule findings cap exactly: nothing is lost, so the package
    // is admitted. One more part is a cap event, and the package takes the base path (C6); that is
    // the unit test `a_report_cap_event_rolls_the_package_back_to_the_base_path`.
    let mut entries = Doc::minimal().entries;
    for i in 0..5000 {
        entries.push((format!("part{i:04}.bin"), b"1".to_vec()));
    }
    let recs = recs_of(entries);
    let reports = check_twin("5000 parts", &recs, index_of(&recs, "part4999.bin")).expect("inside the scope");
    let undeclared = reports[0]["findings"].as_array().unwrap().iter().filter(|f| f["rule"] == "CT-UNDECLARED").count();
    assert_eq!(undeclared, 5000);
}

#[test]
fn more_than_64_duplicate_groups_take_the_base_path() {
    // G = 64 groups are admitted, 65 are not, before any byte is compared.
    let groups = |n: usize| {
        let mut entries = Doc::minimal().entries;
        for i in 0..n {
            entries.push((format!("g{i:03}.xml"), b"<g/>".to_vec()));
        }
        let recs = recs_of(entries);
        let mut seq: Vec<&Rec> = recs.iter().collect();
        seq.extend(recs.iter().filter(|r| rec_name(r).starts_with('g')));
        assemble(&seq)
    };
    assert!(admitted(&groups(64)));
    assert!(!admitted(&groups(65)));
}

// ---- Admission is the whole directory (fix round 1) ---------------------------------------------

fn has_note(report: &Value, needle: &str) -> bool {
    report["coverage_notes"].as_array().unwrap().iter().filter_map(Value::as_str).any(|n| n.contains(needle))
}

/// `Doc::minimal()` and `pad` directories, then `tail`.
fn padded(pad: usize, tail: Vec<(String, Vec<u8>)>) -> Vec<(String, Vec<u8>)> {
    let mut entries = Doc::minimal().entries;
    for i in 0..pad {
        entries.push((format!("pad{i}/"), Vec::new()));
    }
    entries.extend(tail);
    entries
}

/// A record that repeats `name` with different bytes, built by renaming a record of the same length.
fn disputed_pair(name: &str, a: &[u8], b: &[u8]) -> Vec<Rec> {
    let alias = format!("~{}", &name[1..]);
    let recs = recs_of(vec![(name.to_string(), a.to_vec()), (alias.clone(), b.to_vec())]);
    let mut out = Vec::new();
    for (i, mut r) in recs.into_iter().enumerate() {
        if i == 1 {
            r.central[46] = name.as_bytes()[0];
            let at = r.local.windows(alias.len()).position(|w| w == alias.as_bytes()).unwrap();
            r.local[at] = name.as_bytes()[0];
        }
        out.push(r);
    }
    out
}

#[test]
fn an_exact_group_beside_a_disputed_group_past_the_cap_keeps_the_old_path() {
    // Exact main twins, then 19,996 directories and two different `last.xml` records: the last key
    // is reader entry 20,001, past the cap, and its records disagree. Nothing is admitted.
    let recs = recs_of(padded(19_996, vec![]));
    let main = index_of(&recs, "word/document.xml");
    let disputed = disputed_pair("last.xml", b"<a/>", b"<b/>");
    let mut seq: Vec<&Rec> = recs.iter().collect();
    seq.insert(main + 1, &recs[main]);
    seq.extend(&disputed);
    let report = json(&validate_bytes(&assemble(&seq)));
    assert!(!has_note(&report, "byte-identical"), "{:?}", report["coverage_notes"]);
    assert!(
        has_note(&report, "duplicate records for word/document.xml: the other record's content was not examined"),
        "{:?}",
        report["coverage_notes"]
    );
}

#[test]
fn a_group_is_admitted_wherever_its_copies_sit_inside_the_cap() {
    // Two identical `end.xml` records among 19,990 directories, and one of them moved to the front.
    let recs = recs_of(padded(19_990, vec![("end.xml".to_string(), b"<end>".to_vec())]));
    let reports = check_twin("end group", &recs, index_of(&recs, "end.xml")).expect("inside the scope");
    assert!(has_note(&reports[0], "duplicate records for end.xml: both records were examined and are byte-identical"));
}

// ---- Admission needs the entry to be readable (fix round 1) -------------------------------------

fn stored(entries: &[(&str, &[u8])]) -> Vec<Rec> {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(bytes).unwrap();
    }
    split(&w.finish().unwrap().into_inner()).expect("plain archive").0
}

fn minimal_stored() -> Vec<Rec> {
    let doc = Doc::minimal();
    let entries: Vec<(&str, &[u8])> = doc.entries.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    stored(&entries)
}

fn twin_main(recs: &mut [Rec], mutate: impl Fn(&mut Rec)) -> Vec<u8> {
    let main = index_of(recs, "word/document.xml");
    mutate(&mut recs[main]);
    let all: Vec<&Rec> = recs.iter().collect();
    assemble(&[&all[..=main], &[&recs[main]], &all[main + 1..]].concat())
}

#[test]
fn twins_the_loader_cannot_open_keep_the_old_path() {
    // C2: a key that is not read to its end with its CRC checked keeps the whole package on the base
    // path. The same holds for a key outside every group.
    // Compression method 98 in the local and central header of both copies.
    let mut recs = minimal_stored();
    let bytes = twin_main(&mut recs, |r| {
        r.central[10..12].copy_from_slice(&98u16.to_le_bytes());
        r.local[8..10].copy_from_slice(&98u16.to_le_bytes());
    });
    let report = json(&validate_bytes(&bytes));
    assert!(has_note(&report, "could not be read"), "{:?}", report["coverage_notes"]);
    assert!(!has_note(&report, "byte-identical"), "{:?}", report["coverage_notes"]);
    assert!(
        has_note(&report, "duplicate records for word/document.xml: the other record's content was not examined"),
        "{:?}",
        report["coverage_notes"]
    );
}

#[test]
fn twins_that_fail_to_decompress_keep_the_old_path() {
    // The same payload byte flipped in both stored copies, their checksums left as they were.
    let mut recs = minimal_stored();
    let bytes = twin_main(&mut recs, |r| {
        let last = r.local.len() - 1;
        r.local[last] ^= 0x20;
    });
    let report = json(&validate_bytes(&bytes));
    assert!(has_note(&report, "could not be decompressed"), "{:?}", report["coverage_notes"]);
    assert!(!has_note(&report, "byte-identical"), "{:?}", report["coverage_notes"]);
}

#[test]
fn readable_twins_in_a_stored_archive_still_collapse() {
    let mut recs = minimal_stored();
    let bytes = twin_main(&mut recs, |_| {});
    let report = json(&validate_bytes(&bytes));
    assert!(has_note(&report, &twin_note("word/document.xml")), "{:?}", report["coverage_notes"]);
}

// ---- Retained state (fix round 1) ---------------------------------------------------------------

#[test]
fn many_references_to_one_file_are_one_group_inside_the_cap() {
    // 19,995 central records name one small file and hold the same bytes: R = 19,999.
    let recs = recs_of(Doc::minimal().entries);
    let main = index_of(&recs, "word/document.xml");
    let mut seq: Vec<&Rec> = recs.iter().collect();
    for _ in 0..19_995 {
        seq.push(&recs[main]);
    }
    let report = json(&validate_bytes(&assemble(&seq)));
    assert!(has_note(&report, "all 19996 records were examined and are byte-identical"), "{:?}", report["coverage_notes"]);
}

#[test]
fn twenty_thousand_references_to_one_file_keep_the_base_path() {
    // R = 20,001: past the count the walk accepts. It stops at the count and holds no state.
    let recs = recs_of(Doc::minimal().entries);
    let main = index_of(&recs, "word/document.xml");
    let mut seq: Vec<&Rec> = recs.iter().collect();
    for _ in 0..20_000 {
        seq.push(&recs[main]);
    }
    let report = json(&validate_bytes(&assemble(&seq)));
    assert!(!has_note(&report, "byte-identical"), "{:?}", report["coverage_notes"]);
}
