//! #10967 slice 1: byte-identical duplicate records are one source. A package whose repeated
//! names are all exact twin groups reports as the package that holds each record once, plus the
//! identity finding (`PKG-DUP-ENTRY`) and one note. A record that differs in any byte is not a
//! twin and keeps the path it always took.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use serde_json::Value;
use wordcraft_validate::{Report, Severity, Verdict, validate_bytes};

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
/// plus the identity finding. Returns the placement reports.
fn check_twin(label: &str, recs: &[Rec], k: usize) -> Vec<Value> {
    let name = rec_name(&recs[k]);
    let single = json(&validate_bytes(&assemble(&canonical(recs, k))));
    let reports: Vec<Value> = placements(recs, k).iter().map(|p| json(&validate_bytes(&assemble(p)))).collect();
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
    reports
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
        // A group whose entry the loader cannot read is not admitted: it keeps the old path.
        let name = rec_name(&recs[k]);
        let unreadable = canonical["coverage_notes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .any(|n| n.contains(&format!("part {name} could not be")) || n.contains(&format!("({name}) could not be read")));
        if directory_unproven(&canonical) || unreadable {
            continue;
        }
        cases += check_twin(label, &recs, k).len();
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
    assert!(archives >= 20 && cases >= 300, "generator reached {archives} archives and {cases} cases");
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

#[test]
fn exact_twin_arms_report_as_the_singleton_plus_identity() {
    for (stem, doc, name) in arms() {
        let want = expected(stem);
        let (after, front) = (with_twin(&doc, name, false), with_twin(&doc, name, true));
        assert_eq!(json(&validate_bytes(&after)), want, "{stem}: twin at the end");
        assert_eq!(json(&validate_bytes(&front)), want, "{stem}: twin at the front");
    }
}

// ---- Suffix scan --------------------------------------------------------------------------------

/// The same package as `entry_cap`, but the repeated record differs by one byte.
fn disputed_past_the_cap() -> Vec<u8> {
    let (_, doc, name) = arms().into_iter().find(|(s, _, _)| *s == "entry_cap").unwrap();
    let mut d = Doc { entries: doc.entries.clone() };
    let mut alias = name.to_string();
    alias.replace_range(0..1, "~");
    d.entries.push((alias.clone(), [d.get(name).to_vec(), b" ".to_vec()].concat()));
    replace_all(&d.build(), alias.as_bytes(), name.as_bytes())
}

#[test]
fn exact_twin_past_the_entry_cap_is_found_and_collapses() {
    let (_, doc, name) = arms().into_iter().find(|(s, _, _)| *s == "raw_cap_header").unwrap();
    let report = validate_bytes(&with_twin(&doc, name, false));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
    assert!(report.coverage_notes.contains(&twin_note(name)), "{:?}", report.coverage_notes);
    // The same package with the twin removed is the singleton: the twin adds the identity and its
    // note and removes nothing.
    let single = validate_bytes(&doc.build());
    assert_eq!(report.checks_run, single.checks_run);
    assert_eq!(report.findings.len(), single.findings.len() + 1);
    assert_eq!(single.coverage_notes.len() + 1, report.coverage_notes.len());
}

#[test]
fn disputed_record_past_the_entry_cap_is_not_collapsed() {
    let report = validate_bytes(&disputed_past_the_cap());
    assert!(report.coverage_notes.iter().all(|n| !n.contains("byte-identical")), "{:?}", report.coverage_notes);
    let exact = validate_bytes(&with_twin(&arms().into_iter().find(|(s, _, _)| *s == "entry_cap").unwrap().1, "[Content_Types].xml", false));
    assert_ne!(json(&report), json(&exact), "a differing record must not take the exact-twin path");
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
fn a_copy_of_the_second_manifest_spelling_never_changes_the_singleton() {
    // The copy at the end and at the front are one archive's twins: both report as the singleton
    // that holds the lowercase manifest after the original, with the identity finding.
    let recs = recs_of(minimal_and_lowercase_manifest());
    let reports = check_twin("lowercase manifest", &recs, index_of(&recs, "[content_types].xml"));
    let errors: Vec<&str> =
        reports[0]["findings"].as_array().unwrap().iter().filter(|f| f["severity"] == "Error").filter_map(|f| f["rule"].as_str()).collect();
    assert!(errors.contains(&"PKG-CASE-COLLISION") && !errors.contains(&"CT-MAIN-TYPE"), "{errors:?}");
}

#[test]
fn a_copy_of_the_first_manifest_spelling_never_changes_the_singleton() {
    // The lowercase manifest comes first: the mixed-case manifest's copy, wherever it sits, leaves
    // the lowercase one as the manifest the loader reads.
    let mut entries = minimal_and_lowercase_manifest();
    let lower = entries.pop().unwrap();
    entries.insert(0, lower);
    let recs = recs_of(entries);
    let reports = check_twin("mixed-case manifest", &recs, index_of(&recs, "[Content_Types].xml"));
    let errors: Vec<&str> =
        reports[0]["findings"].as_array().unwrap().iter().filter(|f| f["severity"] == "Error").filter_map(|f| f["rule"].as_str()).collect();
    assert!(errors.contains(&"PKG-CASE-COLLISION") && errors.contains(&"CT-MAIN-TYPE"), "{errors:?}");
}

#[test]
fn the_same_record_sequence_has_one_singleton() {
    // L,M,L is a tail copy added to L,M and a front copy added to M,L. It is one archive, so it has
    // one singleton: M,L, the repeated name after the unrepeated ones. L,M is not its singleton.
    let recs = recs_of(minimal_and_lowercase_manifest());
    let k = index_of(&recs, "[content_types].xml");
    let lower = &recs[k];
    let rest: Vec<&Rec> = recs.iter().filter(|r| r.central != lower.central).collect();
    let sequence: Vec<&Rec> = [&[lower], &rest[..], &[lower]].concat();
    let report = json(&validate_bytes(&assemble(&sequence)));
    let mut want = sorted(&json(&validate_bytes(&assemble(&canonical(&recs, k)))), "findings");
    want.push(identity("[content_types].xml").to_string());
    want.sort();
    assert_eq!(sorted(&report, "findings"), want);
    // The other candidate, L,M, is a different archive with different findings.
    let other: Vec<&Rec> = [&[lower], &rest[..]].concat();
    let mut other_want = sorted(&json(&validate_bytes(&assemble(&other))), "findings");
    other_want.push(identity("[content_types].xml").to_string());
    other_want.sort();
    assert_ne!(sorted(&report, "findings"), other_want);
}

#[test]
fn a_copy_of_the_last_part_never_changes_which_findings_survive_the_cap() {
    // 5,001 undeclared parts: the per-rule findings cap keeps the first 5,000 in singleton order.
    let mut entries = Doc::minimal().entries;
    for i in 0..=5000 {
        entries.push((format!("part{i:04}.bin"), b"1".to_vec()));
    }
    let recs = recs_of(entries);
    let reports = check_twin("5001 parts", &recs, index_of(&recs, "part5000.bin"));
    let undeclared = reports[0]["findings"].as_array().unwrap().iter().filter(|f| f["rule"] == "CT-UNDECLARED").count();
    assert_eq!(undeclared, 5000);
}

#[test]
fn a_copy_never_displaces_a_case_collision_at_the_entry_cap() {
    // 20,001 reader keys: the case-colliding pair sits inside the cap in every placement, and the
    // truncation note counts the singleton's records, not the raw ones.
    let mut entries = Doc::minimal().entries;
    for i in 0..19_994 {
        entries.push((format!("pad{i}/"), Vec::new()));
    }
    entries.push(("X.xml".to_string(), b"<x/>".to_vec()));
    entries.push(("x.xml".to_string(), b"<x/>".to_vec()));
    entries.push(("last/".to_string(), Vec::new()));
    let recs = recs_of(entries);
    let reports = check_twin("cap collision", &recs, index_of(&recs, "word/document.xml"));
    let rules: Vec<&str> = reports[0]["findings"].as_array().unwrap().iter().filter_map(|f| f["rule"].as_str()).collect();
    assert!(rules.contains(&"PKG-CASE-COLLISION"), "{rules:?}");
    let notes: Vec<&str> = reports[0]["coverage_notes"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(notes.iter().any(|n| n.contains("holds 20001 records")), "{notes:?}");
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
fn a_group_past_the_cap_is_admitted_wherever_its_copies_sit() {
    // Two identical `end.xml` records at the end, and one of them moved to the front.
    let recs = recs_of(padded(19_996, vec![("end.xml".to_string(), b"<end>".to_vec())]));
    let reports = check_twin("end group", &recs, index_of(&recs, "end.xml"));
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
fn many_references_to_one_file_are_one_group() {
    // 20,001 central records name one small file and hold the same bytes. The raw count is past the
    // cap; the singleton holds that file once.
    let recs = recs_of(Doc::minimal().entries);
    let main = index_of(&recs, "word/document.xml");
    let mut seq: Vec<&Rec> = recs.iter().collect();
    for _ in 0..20_000 {
        seq.push(&recs[main]);
    }
    let report = json(&validate_bytes(&assemble(&seq)));
    assert!(has_note(&report, "all 20001 records were examined and are byte-identical"), "{:?}", report["coverage_notes"]);
    assert!(!has_note(&report, "duplicate entry checking stopped early"), "{:?}", report["coverage_notes"]);
}
