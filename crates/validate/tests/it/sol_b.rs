//! Integration tests for `#8233` Sol B (closed six-row table, exact SHA-256 lookup, rule-scoped
//! header-rule withholding, package-reader coverage safeguards, and verdict precedence).

use std::io::{Cursor, Read, Write};
use std::path::Path;

use wordcraft_validate::{
    INPUT_EXCEEDS_LIMIT_REASON, OUTSIDE_MEASURED_SCOPE_REASON, RowId, RowStatus, Severity, Verdict, format_header_withholding, sol_b_table,
    validate_bytes, validate_path,
};

use crate::common::Doc;

const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = 0x21 | (1 << 5);
const PLAIN: u16 = 20;
const RAW_0314: u16 = 0x0314;
const UNIFORM_45: u16 = 0x002D;

/// Exact compressed payloads of the five synthetic minimal XML parts from the external
/// `word-oracles` measurements archive (`measurements/8233-zip-version-needed/generate_fixtures.py`,
/// not in this repository); all five fixtures `V1`–`V5` share these exact compressed bytes and
/// differ only in their `version_needed` fields.
const ANCHOR_PARTS: &[(&str, u32, u32, &[u8])] = &[
    (
        "[Content_Types].xml",
        0x1afb_8023,
        668,
        &[
            165, 82, 187, 78, 195, 48, 20, 221, 249, 10, 203, 107, 149, 56, 48, 32, 132, 146, 116, 224, 49, 66, 135, 242, 1, 150, 125, 147, 88, 248,
            37, 95, 183, 180, 127, 207, 117, 91, 58, 160, 80, 129, 24, 157, 243, 244, 137, 219, 229, 206, 89, 182, 133, 132, 38, 248, 142, 95, 215,
            13, 103, 224, 85, 208, 198, 143, 29, 127, 91, 63, 87, 119, 156, 97, 150, 94, 75, 27, 60, 116, 124, 15, 200, 151, 253, 85, 187, 222, 71,
            64, 70, 98, 143, 29, 159, 114, 142, 247, 66, 160, 154, 192, 73, 172, 67, 4, 79, 200, 16, 146, 147, 153, 142, 105, 20, 81, 170, 119, 57,
            130, 184, 105, 154, 91, 161, 130, 207, 224, 115, 149, 139, 7, 239, 219, 71, 24, 228, 198, 102, 246, 180, 163, 207, 199, 34, 9, 44, 114,
            246, 112, 36, 150, 172, 142, 203, 24, 173, 81, 50, 19, 46, 182, 94, 127, 75, 169, 78, 9, 53, 41, 15, 28, 156, 76, 196, 5, 17, 184, 152,
            77, 40, 200, 207, 1, 39, 221, 43, 45, 147, 140, 6, 182, 146, 41, 191, 72, 71, 44, 241, 17, 146, 22, 58, 168, 141, 35, 101, 125, 217, 102,
            166, 103, 24, 6, 163, 224, 172, 47, 110, 49, 5, 5, 136, 52, 185, 179, 245, 25, 113, 210, 248, 197, 133, 30, 68, 92, 165, 16, 145, 230,
            76, 240, 247, 30, 95, 123, 21, 117, 69, 13, 34, 164, 108, 0, 127, 149, 72, 214, 255, 190, 56, 148, 95, 161, 65, 207, 100, 139, 195, 227,
            234, 63, 1,
        ],
    ),
    (
        "_rels/.rels",
        0x56a8_166c,
        589,
        &[
            173, 146, 205, 74, 3, 65, 12, 128, 239, 62, 197, 144, 123, 119, 182, 21, 68, 164, 179, 189, 136, 208, 155, 72, 125, 128, 48, 147, 221,
            29, 186, 243, 67, 38, 173, 237, 219, 59, 136, 138, 149, 90, 122, 240, 56, 153, 228, 203, 151, 144, 229, 234, 16, 38, 181, 39, 46, 62, 69,
            3, 243, 166, 5, 69, 209, 38, 231, 227, 96, 224, 117, 243, 52, 187, 7, 85, 4, 163, 195, 41, 69, 50, 112, 164, 2, 171, 238, 102, 249, 66,
            19, 74, 173, 41, 163, 207, 69, 85, 72, 44, 6, 70, 145, 252, 160, 117, 177, 35, 5, 44, 77, 202, 20, 235, 79, 159, 56, 160, 212, 39, 15,
            58, 163, 221, 226, 64, 122, 209, 182, 119, 154, 127, 50, 160, 59, 97, 170, 181, 51, 192, 107, 55, 7, 181, 57, 102, 186, 134, 157, 250,
            222, 91, 122, 76, 118, 23, 40, 202, 153, 22, 191, 50, 42, 25, 121, 32, 49, 240, 150, 216, 105, 247, 25, 110, 42, 22, 244, 121, 155, 197,
            245, 54, 127, 79, 170, 3, 9, 58, 20, 212, 54, 49, 205, 50, 215, 106, 22, 95, 23, 251, 45, 84, 93, 158, 107, 184, 124, 100, 92, 18, 186,
            253, 207, 245, 208, 65, 40, 58, 114, 151, 149, 48, 231, 47, 35, 125, 114, 5, 221, 59,
        ],
    ),
    (
        "word/document.xml",
        0x10a5_cb94,
        431,
        &[
            141, 80, 77, 111, 194, 48, 12, 189, 239, 87, 68, 185, 67, 10, 98, 19, 170, 104, 185, 76, 187, 77, 154, 180, 237, 7, 132, 196, 109, 34,
            53, 113, 228, 152, 21, 246, 235, 151, 22, 80, 175, 187, 60, 127, 63, 251, 249, 112, 188, 132, 65, 252, 0, 101, 143, 177, 145, 155, 117,
            37, 5, 68, 131, 214, 199, 190, 145, 223, 95, 111, 171, 189, 20, 153, 117, 180, 122, 192, 8, 141, 188, 66, 150, 199, 246, 233, 48, 214,
            22, 205, 57, 64, 100, 81, 24, 98, 174, 199, 70, 58, 230, 84, 43, 149, 141, 131, 160, 243, 26, 19, 196, 82, 235, 144, 130, 230, 18, 82,
            175, 70, 36, 155, 8, 13, 228, 92, 22, 132, 65, 109, 171, 234, 69, 5, 237, 163, 188, 211, 208, 127, 104, 176, 235, 188, 129, 215, 251, 1,
            55, 18, 130, 65, 115, 17, 145, 157, 79, 89, 182, 229, 192, 19, 218, 235, 100, 211, 4, 52, 1, 183, 119, 165, 171, 8, 96, 193, 10, 29, 141,
            67, 18, 157, 191, 240, 153, 224, 160, 166, 150, 9, 105, 198, 121, 48, 131, 225, 143, 121, 58, 245, 159, 191, 98, 156, 132, 110, 182, 219,
            93, 121, 212, 88, 187, 226, 63, 239, 139, 175, 110, 13, 239, 154, 74, 150, 49, 149, 252, 238, 214, 66, 190, 119, 188, 132, 39, 100, 198,
            176, 196, 3, 116, 143, 170, 154, 151, 62, 246, 169, 135, 0, 181, 188, 186, 253, 3,
        ],
    ),
    (
        "docProps/core.xml",
        0x3041_f143,
        262,
        &[
            101, 206, 193, 106, 195, 48, 16, 4, 208, 123, 191, 66, 232, 30, 175, 157, 64, 9, 70, 118, 110, 61, 247, 208, 124, 192, 178, 218, 216,
            162, 210, 74, 72, 155, 146, 254, 125, 157, 82, 124, 233, 113, 152, 225, 49, 238, 242, 72, 209, 124, 113, 109, 33, 203, 100, 135, 174,
            183, 134, 133, 178, 15, 178, 76, 246, 250, 241, 118, 56, 91, 211, 20, 197, 99, 204, 194, 147, 253, 230, 102, 47, 243, 139, 163, 50, 82,
            174, 252, 94, 115, 225, 170, 129, 155, 217, 32, 105, 35, 149, 201, 174, 170, 101, 4, 104, 180, 114, 194, 214, 109, 11, 217, 202, 91, 174,
            9, 117, 139, 117, 129, 130, 244, 137, 11, 195, 177, 239, 95, 33, 177, 162, 71, 69, 120, 130, 135, 178, 139, 246, 143, 244, 180, 147, 229,
            94, 227, 47, 224, 9, 56, 114, 98, 209, 6, 67, 55, 128, 157, 157, 167, 81, 131, 70, 158, 207, 199, 211, 201, 160, 208, 154, 171, 185, 133,
            135, 222, 43, 59, 216, 91, 7, 255, 174, 207, 63,
        ],
    ),
    (
        "docProps/app.xml",
        0x8a85_a3ec,
        211,
        &[
            77, 142, 193, 10, 194, 48, 16, 68, 239, 126, 69, 200, 189, 77, 245, 32, 34, 105, 139, 32, 222, 68, 15, 138, 231, 144, 108, 109, 160, 217,
            13, 201, 42, 245, 239, 13, 30, 212, 227, 240, 102, 30, 163, 251, 57, 76, 226, 9, 41, 123, 194, 86, 46, 235, 70, 10, 64, 75, 206, 227,
            189, 149, 215, 203, 161, 218, 72, 145, 217, 160, 51, 19, 33, 180, 242, 5, 89, 246, 221, 66, 159, 19, 69, 72, 236, 33, 139, 98, 192, 220,
            202, 145, 57, 110, 149, 202, 118, 132, 96, 114, 93, 48, 22, 50, 80, 10, 134, 75, 76, 119, 69, 195, 224, 45, 236, 201, 62, 2, 32, 171, 85,
            211, 172, 21, 204, 12, 232, 192, 85, 241, 43, 148, 157, 222, 197, 56, 121, 107, 184, 156, 234, 142, 222, 38, 202, 52, 176, 56, 125, 246,
            226, 70, 201, 105, 245, 95, 209, 234, 119, 167, 123, 3,
        ],
    ),
];

fn build_anchor_zip(version_for: impl Fn(&str, bool) -> u16) -> Vec<u8> {
    let mut body = Vec::new();
    let mut central = Vec::new();
    for &(name, crc, raw_len, comp) in ANCHOR_PARTS {
        let name_b = name.as_bytes();
        let offset = u32::try_from(body.len()).unwrap_or(0);
        let comp_len = u32::try_from(comp.len()).unwrap_or(0);
        let name_len = u16::try_from(name_b.len()).unwrap_or(0);
        let local_ver = version_for(name, true);
        let central_ver = version_for(name, false);
        body.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        body.extend_from_slice(&local_ver.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&8u16.to_le_bytes());
        body.extend_from_slice(&DOS_TIME.to_le_bytes());
        body.extend_from_slice(&DOS_DATE.to_le_bytes());
        body.extend_from_slice(&crc.to_le_bytes());
        body.extend_from_slice(&comp_len.to_le_bytes());
        body.extend_from_slice(&raw_len.to_le_bytes());
        body.extend_from_slice(&name_len.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(name_b);
        body.extend_from_slice(comp);

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&central_ver.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&DOS_TIME.to_le_bytes());
        central.extend_from_slice(&DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&raw_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let count = u16::try_from(ANCHOR_PARTS.len()).unwrap_or(0);
    let cd_size = u32::try_from(central.len()).unwrap_or(0);
    let cd_off = u32::try_from(body.len()).unwrap_or(0);
    let mut out = body;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn v1_r4_bytes() -> Vec<u8> {
    build_anchor_zip(|name, _| if name == "[Content_Types].xml" { RAW_0314 } else { PLAIN })
}

fn v2_central_normalized_bytes() -> Vec<u8> {
    build_anchor_zip(|name, local| if name == "[Content_Types].xml" && local { RAW_0314 } else { PLAIN })
}

fn v3_local_normalized_bytes() -> Vec<u8> {
    build_anchor_zip(|name, local| if name == "[Content_Types].xml" && !local { RAW_0314 } else { PLAIN })
}

fn v4_r5_bytes() -> Vec<u8> {
    build_anchor_zip(|_, _| PLAIN)
}

fn v5_r6_bytes() -> Vec<u8> {
    build_anchor_zip(|_, _| UNIFORM_45)
}

#[test]
fn closed_table_holds_only_six_pinned_rows_and_all_ship_withheld_after_step_0() {
    let table = sol_b_table();
    assert_eq!(table.len(), 6);
    assert_eq!(table.iter().map(|r| r.id).collect::<Vec<_>>(), vec![RowId::R1, RowId::R2, RowId::R3, RowId::R4, RowId::R5, RowId::R6]);
    // R1 has digest known, bytes lost; R2/R3 have no byte-exact identity; R4-R6 have 1667-byte pins.
    assert!(table[0].sha256.is_some() && table[0].byte_len.is_none());
    assert!(table[1].sha256.is_none() && table[1].byte_len.is_none());
    assert!(table[2].sha256.is_none() && table[2].byte_len.is_none());
    for row in &table[3..6] {
        assert!(row.sha256.is_some());
        assert_eq!(row.byte_len, Some(1667));
    }
    // Step 0 offline certification yielded 0/6 certified rows: every row ships Withheld.
    for row in table {
        assert!(matches!(row.status, RowStatus::Withheld(_)), "row {:?} must ship Withheld after Step 0", row.id);
    }
}

/// Rebuild a copy of `base_zip` (e.g. V4) with additional XML entries appended, preserving all
/// original entries and their exact bytes. Allows duplicate names (by writing raw placeholder names
/// and renaming) or ASCII-case-variant names in either order.
fn zip_with_extra_entries(base_zip: &[u8], extras: &[(&str, &[u8])]) -> Vec<u8> {
    let mut reader = zip::ZipArchive::new(Cursor::new(base_zip)).expect("base zip must open");
    let mut out = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut out);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for i in 0..reader.len() {
        let mut entry = reader.by_index(i).expect("base entry");
        let name = entry.name().to_string();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).expect("read base entry");
        writer.start_file(&name, opts).expect("start base entry");
        writer.write_all(&buf).expect("write base entry");
    }
    for (name, body) in extras {
        writer.start_file(*name, opts).expect("start extra entry");
        writer.write_all(body).expect("write extra entry");
    }
    writer.finish().expect("finish zip");
    out.into_inner()
}

const ANCHOR_NO_RELS_NOTE: &str = "the main part word/document.xml has no relationships part; typed targets were not checked";

#[test]
fn production_withheld_rows_r4_r5_r6_withhold_rule_scoped_without_grading_or_version_credit() {
    for (row_label, bytes) in [("R4", v1_r4_bytes()), ("R5", v4_r5_bytes()), ("R6", v5_r6_bytes())] {
        assert_eq!(bytes.len(), 1667);
        let report = validate_bytes(&bytes);
        // Rule-scoped withholding: remaining structural checks complete -> Verdict::Pass,
        // while PKG-ZIP-VERSION-NEEDED stays withheld with zero findings and zero checks_run credit
        // and the restored PKG-DUP-ENTRY / PKG-CASE-COLLISION rules run normally.
        assert_eq!(report.verdict, Verdict::Pass, "{row_label}: {report:?}");
        assert!(report.findings.is_empty(), "{row_label}: withheld row must emit no version finding: {report:?}");
        assert_eq!(crate::non_header_notes(&report), [ANCHOR_NO_RELS_NOTE], "{row_label}: unexpected non-header notes: {report:?}");
        assert!(!report.checks_run.contains(&"PKG-ZIP-VERSION-NEEDED"), "{row_label}: {report:?}");
        assert!(report.checks_run.contains(&"PKG-DUP-ENTRY"), "{row_label}: {report:?}");
        assert!(report.checks_run.contains(&"PKG-CASE-COLLISION"), "{row_label}: {report:?}");
        let rules: Vec<&str> = report.header_withholdings.iter().map(|w| w.rule).collect();
        assert_eq!(rules, ["PKG-ZIP-VERSION-NEEDED"], "{row_label}: {report:?}");
        let ver = &report.header_withholdings[0];
        assert_eq!(ver.row, Some(row_label));
        assert!(ver.reason.contains("Step 0 offline certification incomplete"), "{row_label}: {}", ver.reason);
        for w in &report.header_withholdings {
            let formatted = format_header_withholding(w);
            assert!(report.coverage_notes.contains(&formatted), "{row_label}: missing note {formatted:?}");
        }
        // JSON serialization preserves explicit scope disclosure alongside Pass.
        let json = serde_json::to_value(&report).unwrap_or_default();
        assert_eq!(json["verdict"], "Pass");
        assert_eq!(json["header_withholdings"][0]["row"], row_label);
        assert_eq!(json["header_withholdings"].as_array().map(Vec::len), Some(1));
    }
}

#[test]
fn v2_and_v3_single_entry_analogues_are_not_substituted_for_r2_r3() {
    for (label, bytes) in [("V2-central-normalized", v2_central_normalized_bytes()), ("V3-local-normalized", v3_local_normalized_bytes())] {
        assert_eq!(bytes.len(), 1667);
        let report = validate_bytes(&bytes);
        crate::assert_header_withheld_pass(&report);
        assert_eq!(crate::non_header_notes(&report), [ANCHOR_NO_RELS_NOTE], "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label}: {report:?}");
    }
}

#[test]
fn near_miss_one_byte_mutations_of_r4_r5_r6_miss_closed_table_and_withhold() {
    for (name, base) in [("R4/V1", v1_r4_bytes()), ("R5/V4", v4_r5_bytes()), ("R6/V5", v5_r6_bytes())] {
        // One-byte append, one-byte truncation, and single-byte flips (including the final EOCD comment byte).
        let mut appended = base.clone();
        appended.push(0x00);
        let mut truncated = base.clone();
        truncated.pop();
        let mut flipped_first = base.clone();
        flipped_first[0] ^= 0x01;
        let mut flipped_mid = base.clone();
        flipped_mid[base.len() / 2] ^= 0x01;
        let mut flipped_last = base.clone();
        if let Some(last) = flipped_last.last_mut() {
            *last ^= 0x01;
        }
        for (kind, bytes) in
            [("append", appended), ("truncate", truncated), ("flip-first", flipped_first), ("flip-mid", flipped_mid), ("flip-last", flipped_last)]
        {
            let report = validate_bytes(&bytes);
            assert_ne!(report.verdict, Verdict::Pass, "{name}/{kind}: {report:?}");
            assert!(!report.findings.iter().any(|f| f.rule == "PKG-ZIP-VERSION-NEEDED"), "{name}/{kind}: {report:?}");
            assert!(!report.checks_run.contains(&"PKG-ZIP-VERSION-NEEDED"), "{name}/{kind}: {report:?}");
            let rules: Vec<&str> = report.header_withholdings.iter().map(|w| w.rule).collect();
            assert_eq!(rules, ["PKG-ZIP-VERSION-NEEDED"], "{name}/{kind}: {report:?}");
            for w in &report.header_withholdings {
                assert_eq!(w.row, None, "{name}/{kind} must not match any table row: {w:?}");
                assert_eq!(w.reason, OUTSIDE_MEASURED_SCOPE_REASON);
            }
        }
    }

    // Valid-ZIP 1-byte comment extension on R4/V1 (keeps 0x0314 headers, changes full-file SHA-256):
    // misses the closed table, emits zero header findings, keeps Pass with outside-scope notes only.
    let mut commented = v1_r4_bytes();
    let eocd = commented.len() - 22;
    commented[eocd + 20..eocd + 22].copy_from_slice(&1u16.to_le_bytes());
    commented.push(b' ');
    let report = validate_bytes(&commented);
    crate::assert_header_withheld_pass(&report);
    assert_eq!(crate::non_header_notes(&report), [ANCHOR_NO_RELS_NOTE], "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");
}

#[test]
fn ordinary_unmeasured_controls_pass_with_rule_scoped_header_withholdings() {
    let minimal = validate_bytes(&Doc::minimal().build());
    crate::assert_header_withheld_pass_clean(&minimal);
    assert!(minimal.findings.is_empty(), "{minimal:?}");

    // V4 with two distinct extra XML entries passes cleanly in both ZIP orders, with only the three
    // rule-scoped header withholding notes (plus V4's baseline no-rels note) present.
    let v4 = v4_r5_bytes();
    let fwd = validate_bytes(&zip_with_extra_entries(&v4, &[("word/extra1.xml", b"<a/>"), ("word/extra2.xml", b"<b/>")]));
    let rev = validate_bytes(&zip_with_extra_entries(&v4, &[("word/extra2.xml", b"<b/>"), ("word/extra1.xml", b"<a/>")]));
    for (order, report) in [("fwd", &fwd), ("rev", &rev)] {
        crate::assert_header_withheld_pass(report);
        assert_eq!(crate::non_header_notes(report), [ANCHOR_NO_RELS_NOTE], "{order}: {report:?}");
        assert!(report.findings.is_empty(), "{order}: {report:?}");
    }
    assert_eq!(fwd, rev);
}

#[test]
fn isolated_duplicate_entry_fails_with_pkg_dup_entry_in_both_orders() {
    // 1. Doc::minimal() whose sole defect is duplicate word/dupA.xml in both payload orders.
    let make_minimal_dup = |bodies: [&[u8]; 2]| {
        let mut d = Doc::minimal();
        d.set("word/dupA.xml", bodies[0].to_vec());
        d.set("word/dupB.xml", bodies[1].to_vec());
        crate::common::replace_all(&d.build(), b"word/dupB.xml", b"word/dupA.xml")
    };
    let min_fwd = validate_bytes(&make_minimal_dup([b"<a/>", b"<b/>"]));
    let min_rev = validate_bytes(&make_minimal_dup([b"<b/>", b"<a/>"]));
    for (order, report) in [("min-fwd", &min_fwd), ("min-rev", &min_rev)] {
        assert_eq!(report.verdict, Verdict::Fail, "{order}: {report:?}");
        crate::assert_unmeasured_header_withholdings(report);
        assert!(report.checks_run.contains(&"PKG-DUP-ENTRY"), "{order}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{order}: {report:?}");
        assert_eq!(
            (report.findings[0].rule, report.findings[0].severity, report.findings[0].part.as_deref(), report.findings[0].message.as_str()),
            ("PKG-DUP-ENTRY", Severity::Error, None, "the entry word/dupA.xml appears more than once in the archive"),
            "{order}: {report:?}"
        );
        assert_eq!(
            crate::non_header_notes(report),
            ["duplicate records for word/dupA.xml: the other record's content was not examined; dependent absence checks were skipped"],
            "{order}: {report:?}"
        );
    }
    assert_eq!(min_fwd, min_rev);

    // 2. V4 with two identical XML entries (word/ext1.xml) in both payload orders.
    let v4 = v4_r5_bytes();
    let v4_fwd_zip = crate::common::replace_all(
        &zip_with_extra_entries(&v4, &[("word/ext1.xml", b"<a/>"), ("word/ext2.xml", b"<b/>")]),
        b"word/ext2.xml",
        b"word/ext1.xml",
    );
    let v4_rev_zip = crate::common::replace_all(
        &zip_with_extra_entries(&v4, &[("word/ext1.xml", b"<b/>"), ("word/ext2.xml", b"<a/>")]),
        b"word/ext2.xml",
        b"word/ext1.xml",
    );
    let v4_fwd = validate_bytes(&v4_fwd_zip);
    let v4_rev = validate_bytes(&v4_rev_zip);
    for (order, report) in [("v4-fwd", &v4_fwd), ("v4-rev", &v4_rev)] {
        assert_eq!(report.verdict, Verdict::Fail, "{order}: {report:?}");
        crate::assert_unmeasured_header_withholdings(report);
        assert!(report.checks_run.contains(&"PKG-DUP-ENTRY"), "{order}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{order}: {report:?}");
        assert_eq!(
            (report.findings[0].rule, report.findings[0].severity, report.findings[0].part.as_deref(), report.findings[0].message.as_str()),
            ("PKG-DUP-ENTRY", Severity::Error, None, "the entry word/ext1.xml appears more than once in the archive"),
            "{order}: {report:?}"
        );
        assert_eq!(
            crate::non_header_notes(report),
            [
                "duplicate records for word/ext1.xml: the other record's content was not examined; dependent absence checks were skipped",
                ANCHOR_NO_RELS_NOTE,
            ],
            "{order}: {report:?}"
        );
    }
    assert_eq!(v4_fwd, v4_rev);
}

#[test]
fn isolated_case_variant_fails_with_pkg_case_collision_in_both_orders() {
    // 1. Doc::minimal() with ASCII case-variant XML entries in both orders.
    let make_minimal_case = |entries: [(&str, &[u8]); 2]| {
        let mut d = Doc::minimal();
        d.set(entries[0].0, entries[0].1.to_vec());
        d.set(entries[1].0, entries[1].1.to_vec());
        d.build()
    };
    let min_fwd = validate_bytes(&make_minimal_case([("word/Case.xml", b"<a/>"), ("word/case.xml", b"<b/>")]));
    let min_rev = validate_bytes(&make_minimal_case([("word/case.xml", b"<b/>"), ("word/Case.xml", b"<a/>")]));
    for (order, report) in [("min-fwd", &min_fwd), ("min-rev", &min_rev)] {
        assert_eq!(report.verdict, Verdict::Fail, "{order}: {report:?}");
        crate::assert_unmeasured_header_withholdings(report);
        assert!(report.checks_run.contains(&"PKG-CASE-COLLISION"), "{order}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{order}: {report:?}");
        assert_eq!(
            (report.findings[0].rule, report.findings[0].severity, report.findings[0].part.as_deref(), report.findings[0].message.as_str()),
            ("PKG-CASE-COLLISION", Severity::Error, None, "part names differ only by ASCII case: word/Case.xml, word/case.xml"),
            "{order}: {report:?}"
        );
        assert!(crate::non_header_notes(report).is_empty(), "{order}: {report:?}");
    }
    assert_eq!(min_fwd, min_rev);

    // 2. V4 with ASCII case-variant XML entries in both orders.
    let v4 = v4_r5_bytes();
    let v4_fwd = validate_bytes(&zip_with_extra_entries(&v4, &[("word/Extra.xml", b"<a/>"), ("word/extra.xml", b"<b/>")]));
    let v4_rev = validate_bytes(&zip_with_extra_entries(&v4, &[("word/extra.xml", b"<b/>"), ("word/Extra.xml", b"<a/>")]));
    for (order, report) in [("v4-fwd", &v4_fwd), ("v4-rev", &v4_rev)] {
        assert_eq!(report.verdict, Verdict::Fail, "{order}: {report:?}");
        crate::assert_unmeasured_header_withholdings(report);
        assert!(report.checks_run.contains(&"PKG-CASE-COLLISION"), "{order}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{order}: {report:?}");
        assert_eq!(
            (report.findings[0].rule, report.findings[0].severity, report.findings[0].part.as_deref(), report.findings[0].message.as_str()),
            ("PKG-CASE-COLLISION", Severity::Error, None, "part names differ only by ASCII case: word/Extra.xml, word/extra.xml"),
            "{order}: {report:?}"
        );
        assert_eq!(crate::non_header_notes(report), [ANCHOR_NO_RELS_NOTE], "{order}: {report:?}");
    }
    assert_eq!(v4_fwd, v4_rev);
}

#[test]
fn calibration_header_fixtures_match_base_findings_plus_version_withholding() {
    let cal_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration");

    // 02-dup-entry: matches base verdict, findings (PKG-DUP-ENTRY + 2 NOTE-PR-LISTING),
    // checks_run, and skipped-body note, plus the single PKG-ZIP-VERSION-NEEDED withholding.
    let r02 = validate_bytes(&std::fs::read(cal_dir.join("02-dup-entry.docx")).expect("02-dup-entry.docx"));
    assert_eq!(r02.verdict, Verdict::Fail, "{r02:?}");
    crate::assert_unmeasured_header_withholdings(&r02);
    assert!(r02.checks_run.contains(&"PKG-DUP-ENTRY"), "{r02:?}");
    assert!(r02.checks_run.contains(&"PKG-CASE-COLLISION"), "{r02:?}");
    assert_eq!(r02.findings.iter().map(|f| f.rule).collect::<Vec<_>>(), ["PKG-DUP-ENTRY", "NOTE-PR-LISTING", "NOTE-PR-LISTING"]);
    assert_eq!(r02.findings[0].message, "the entry word/document.xml appears more than once in the archive");
    assert_eq!(
        crate::non_header_notes(&r02),
        ["duplicate records for word/document.xml: the other record's content was not examined; dependent absence checks were skipped"],
        "{r02:?}"
    );

    // 03-case-collision: matches base verdict, findings (PKG-CASE-COLLISION naming both spellings
    // + 2 NOTE-PR-LISTING), checks_run, and zero non-header notes, plus PKG-ZIP-VERSION-NEEDED withholding.
    let r03 = validate_bytes(&std::fs::read(cal_dir.join("03-case-collision.docx")).expect("03-case-collision.docx"));
    assert_eq!(r03.verdict, Verdict::Fail, "{r03:?}");
    crate::assert_unmeasured_header_withholdings(&r03);
    assert!(r03.checks_run.contains(&"PKG-DUP-ENTRY"), "{r03:?}");
    assert!(r03.checks_run.contains(&"PKG-CASE-COLLISION"), "{r03:?}");
    assert_eq!(r03.findings.iter().map(|f| f.rule).collect::<Vec<_>>(), ["PKG-CASE-COLLISION", "NOTE-PR-LISTING", "NOTE-PR-LISTING"]);
    assert_eq!(r03.findings[0].message, "part names differ only by ASCII case: word/Document.xml, word/document.xml");
    assert!(crate::non_header_notes(&r03).is_empty(), "{r03:?}");
}

#[test]
fn real_failure_with_coverage_gaps_and_withholdings_stays_fail_and_preserves_reasons() {
    let cal_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration");
    for fixture in ["01-not-zip.docx", "04-no-content-types.docx", "05-no-main.docx", "08-xml-malformed-main.docx"] {
        let bytes = std::fs::read(cal_dir.join(fixture)).unwrap_or_default();
        assert!(!bytes.is_empty(), "{fixture}");
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Fail, "{fixture}: real failure must win over header withholding: {report:?}");
        crate::assert_unmeasured_header_withholdings(&report);
    }

    // Real Errors (CT-UNDECLARED, PKG-DUP-ENTRY, PKG-CASE-COLLISION) combined with skipped-body
    // note and PKG-ZIP-VERSION-NEEDED withholding -> Fail wins and every note/withholding survives.
    let mut d = Doc::minimal();
    d.set("word/dupA.xml", b"<a/>".to_vec());
    d.set("word/dupB.xml", b"<b/>".to_vec());
    d.set("word/Case.xml", b"<c/>".to_vec());
    d.set("word/case.xml", b"<d/>".to_vec());
    d.set("word/undeclared.bin", b"raw".to_vec());
    let zip = crate::common::replace_all(&d.build(), b"word/dupB.xml", b"word/dupA.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    crate::assert_unmeasured_header_withholdings(&report);
    assert!(report.findings.iter().any(|f| f.rule == "CT-UNDECLARED"), "{report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{report:?}");
    let notes = crate::non_header_notes(&report);
    assert!(notes.iter().any(|n| n.contains("duplicate records for word/dupA.xml")), "{notes:?}");
}

#[test]
fn oversized_file_preserves_named_header_withholdings_and_incomplete_verdict() {
    let sparse = std::env::temp_dir().join(format!("wordcraft-solb-oversized-{}.docx", std::process::id()));
    let created = std::fs::File::create(&sparse).and_then(|f| f.set_len((512 << 20) + 1));
    assert!(created.is_ok(), "create sparse file: {created:?}");
    let report = validate_path(&sparse);
    let _ = std::fs::remove_file(&sparse);
    let report = match report {
        Ok(r) => r,
        Err(e) => panic!("validate_path on sparse file failed: {e}"),
    };
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.checks_run.is_empty(), "{report:?}");
    let rules: Vec<&str> = report.header_withholdings.iter().map(|w| w.rule).collect();
    assert_eq!(rules, ["PKG-ZIP-VERSION-NEEDED"]);
    for w in &report.header_withholdings {
        assert_eq!(w.row, None);
        assert_eq!(w.reason, INPUT_EXCEEDS_LIMIT_REASON);
    }
    assert!(report.coverage_notes.iter().any(|n| n.contains("examination limit; it was not examined")), "{report:?}");
}
