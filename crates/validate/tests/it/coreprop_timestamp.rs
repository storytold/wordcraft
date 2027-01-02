//! Integration tests for `COREPROP-TIMESTAMP` (#8425): literal measured-cell table,
//! abstention surface, structural boundaries, `xsi:type` handling, and anchored calibration fixtures.

use crate::common::{CT_COMMENTS, CT_CORE_PROPS, Doc, REL_CORE_PROPS, rels_xml, sha256_hex};
use std::fmt::Write as _;
use std::io::{Cursor, Read, Write};
use wordcraft_validate::{Evidence, Finding, Report, Severity, Verdict, validate_bytes};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

fn validate(doc: &Doc) -> Report {
    validate_bytes(&doc.build())
}

fn has(report: &Report, rule: &str) -> bool {
    report.findings.iter().any(|f| f.rule == rule)
}

fn assert_finding<'a>(report: &'a Report, rule: &str, part: Option<&str>) -> &'a Finding {
    report
        .findings
        .iter()
        .find(|f| f.rule == rule && f.part.as_deref() == part)
        .unwrap_or_else(|| panic!("expected {rule} on {part:?}, got findings: {:?}", report.findings))
}

fn doc_with_core_xml(core_xml: &str) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml);
    let root_rels = rels_xml(&format!(
        concat!(
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{}" Target="docProps/core.xml"/>"#,
        ),
        REL_CORE_PROPS,
    ));
    d.set("_rels/.rels", root_rels);
    d
}

fn core_xml_with_pair(created: &str, modified: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
            r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            r#"<dc:title>Test</dc:title>"#,
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        created, modified,
    )
}

fn core_xml_with_modified(value: &str) -> String {
    core_xml_with_pair("2026-12-02T15:04:05Z", value)
}

fn core_xml_with_created(value: &str) -> String {
    core_xml_with_pair(value, "2026-12-02T15:04:05Z")
}

fn core_xml_with_modified_probe(modified_inner: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
            r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
            r#"xmlns:probe="urn:wordcraft:probe">"#,
            r#"<dc:title>Test</dc:title>"#,
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        modified_inner,
    )
}

fn core_xml_with_created_probe(created_inner: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
            r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
            r#"xmlns:probe="urn:wordcraft:probe">"#,
            r#"<dc:title>Test</dc:title>"#,
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        created_inner,
    )
}

/// Campaign tag legend for the `COREPROP-TIMESTAMP` measured tables below (every tag corresponds
/// to a Windows Word probe v2 campaign documented in `crates/validate/corpus/EVIDENCE.md`):
///
/// - `[T]`: Law trial (61 fixtures on `dcterms:modified`: 16 OPEN, 45 REFUSE; refusals re-probed in Tranche A, zero flips).
/// - `[A]`, `[A §6]`: Tranche A finish sweep (43 fixtures, including the 14-form `dcterms:created` suite `[A §6]`).
/// - `[B]`, `[B3]`, `[B10-control]`, `[B25]`, `[B27]`–`[B39]`: Boundary campaign fixtures 1–39 (two independent fresh Word sessions, zero flips); `[A/B]` and `[B/A]` denote rows corroborated across Tranche A and the boundary campaign.
/// - `[T+]`, `[B/T+]`: Positive-offset top-up (and boundary corroboration).
/// - `[N]`: Negative-offset top-up.
/// - `[F: R1]`–`[F: R5]`, `[F: R3 / A]`: Fraction-residual batch (and Tranche A corroboration).
/// - `[M]`, `[M/F]`, `[M/T+]`, `[M/N]`: Offset-minutes batch (and fraction/offset top-up corroborations).
/// - `[Top-up 2026-12-04]`: Fraction-offset and no-timezone top-up (two independent fresh sessions).
/// - `[CTRL]`: Canonical control (`2026-12-02T15:04:05Z`, `RESULTS2` and `RESULTS3`).
/// - `[G01]`–`[G18]`, `[G20]`–`[G89]`: `RESULTS2` generalized-cells campaign (88 numbered cells; no `G19` in record; two fresh sessions, zero flips).
/// - `[H01]`–`[H29]`: `RESULTS3` round-3 boundary-settling campaign (29 numbered cells; two fresh sessions, zero flips).
///
/// `[T]` Law trial: 16 measured OPEN rows on `dcterms:modified`.
const COREPROP_TRIAL_OPENS: &[(&str, &str)] = &[
    ("[T] canonical UTC", "2026-12-02T15:04:05Z"),
    ("[T] date-only bare", "2026-12-02"),
    ("[T] datetime no timezone", "2026-12-02T15:04:05"),
    ("[T] offset +02:00", "2026-12-02T15:04:05+02:00"),
    ("[T] compact offset +0200", "2026-12-02T15:04:05+0200"),
    ("[T] offset -05:00", "2026-12-02T15:04:05-05:00"),
    ("[T] offset +00:00", "2026-12-02T15:04:05+00:00"),
    ("[T] fraction 3 digits with Z", "2026-12-02T15:04:05.123Z"),
    ("[T] fraction 6 digits with Z", "2026-12-02T15:04:05.123456Z"),
    ("[T] fraction 3 digits with +02:00", "2026-12-02T15:04:05.123+02:00"),
    ("[T] Feb 29 leap datetime", "2024-02-29T15:04:05Z"),
    ("[T] year 9999", "9999-12-31T23:59:59Z"),
    ("[T] year-only", "2026"),
    ("[T] year-month", "2026-12"),
    ("[T] time-only", "15:04:05Z"),
    ("[T] offset minute 99 (+02:99)", "2026-12-02T15:04:05+02:99"),
];

/// `[T]` Law trial: 45 measured REFUSE rows on `dcterms:modified` (no surplus rows).
const COREPROP_TRIAL_REFUSES: &[(&str, &str, &str)] = &[
    ("[T] hour 25", "2026-12-02T25:04:05Z", "time-range"),
    ("[T] month 13", "2026-13-02T15:04:05Z", "calendar"),
    ("[T] month 00", "2026-00-02T15:04:05Z", "calendar"),
    ("[T] day 32", "2026-12-32T15:04:05Z", "calendar"),
    ("[T] day 00", "2026-12-00T15:04:05Z", "calendar"),
    ("[T] minute 60", "2026-12-02T15:60:05Z", "time-range"),
    ("[T] second 60", "2026-12-02T15:04:60Z", "time-range"),
    ("[T] empty", "", "empty"),
    ("[T] garbage", "garbage", "lexical"),
    ("[T] lowercase z", "2026-12-02T15:04:05z", "timezone"),
    ("[T] missing seconds", "2026-12-02T15:04Z", "lexical"),
    ("[T] space separator", "2026-12-02 15:04:05Z", "lexical"),
    ("[T] UTC suffix", "2026-12-02T15:04:05UTC", "timezone"),
    ("[T] GMT suffix", "2026-12-02T15:04:05GMT", "timezone"),
    ("[T] double ZZ", "2026-12-02T15:04:05ZZ", "timezone"),
    ("[T] basic format", "20261202T150405Z", "lexical"),
    ("[T] no-colons time", "2026-12-02T150405Z", "lexical"),
    ("[T] lowercase t", "2026-12-02t15:04:05Z", "lexical"),
    ("[T] slash separator", "2026/12/02T15:04:05Z", "lexical"),
    ("[T] dot separator", "2026.12.02T15:04:05Z", "lexical"),
    ("[T] US format", "12/02/2026", "lexical"),
    ("[T] week date", "2026-W49-3", "lexical"),
    ("[T] ordinal date", "2026-336", "lexical"),
    ("[T] epoch integer", "1764702245", "lexical"),
    ("[T] 2-digit year", "26-12-02T15:04:05Z", "lexical"),
    ("[T] 5-digit year 02026", "02026-12-02T15:04:05Z", "lexical"),
    ("[T] year 0000", "0000-12-02T15:04:05Z", "calendar"),
    ("[T] single-digit month", "2026-2-02T15:04:05Z", "lexical"),
    ("[T] single-digit day", "2026-12-2T15:04:05Z", "lexical"),
    ("[T] single-digit hour", "2026-12-02T5:04:05Z", "lexical"),
    ("[T] date-only + Z", "2026-12-02Z", "timezone"),
    ("[T] date-only + +02:00", "2026-12-02+02:00", "timezone"),
    ("[T] offset hour-only +02", "2026-12-02T15:04:05+02", "timezone"),
    ("[T] offset single-digit hour +2:00", "2026-12-02T15:04:05+2:00", "timezone"),
    ("[T] offset hour +25:00", "2026-12-02T15:04:05+25:00", "timezone"),
    ("[T] comma fraction", "2026-12-02T15:04:05,123Z", "fraction"),
    ("[T] trailing-dot fraction", "2026-12-02T15:04:05.Z", "fraction"),
    ("[T] 9-digit fraction with Z", "2026-12-02T15:04:05.123456789Z", "fraction"),
    ("[T] Feb 30", "2026-02-30T15:04:05Z", "calendar"),
    ("[T] leap second 23:59:60", "2026-12-02T23:59:60Z", "time-range"),
    ("[T] hour 24:00:00", "2026-12-02T24:00:00Z", "time-range"),
    ("[T] leading space", " 2026-12-02T15:04:05Z", "whitespace"),
    ("[T] trailing space", "2026-12-02T15:04:05Z ", "whitespace"),
    ("[T] all-space", "   ", "whitespace"),
    ("[T] 5-digit year 10000", "10000-01-01T00:00:00Z", "lexical"),
];

/// Post-trial measured OPEN rows on `dcterms:modified` (`[A]`, `[B]`, `[T+]`, `[N]`, `[F]`, `[Top-up 2026-12-04]`): 24 rows.
const COREPROP_POST_TRIAL_MODIFIED_OPENS: &[(&str, &str)] = &[
    ("[B10-control] date-only leap day", "2024-02-29"),
    ("[B] fraction 1 digit with Z", "2026-12-02T15:04:05.1Z"),
    ("[B] fraction 2 digits with Z", "2026-12-02T15:04:05.12Z"),
    ("[B] fraction 4 digits with Z", "2026-12-02T15:04:05.1234Z"),
    ("[B] fraction 5 digits with Z", "2026-12-02T15:04:05.12345Z"),
    ("[B] fraction 7 digits with Z", "2026-12-02T15:04:05.1234567Z"),
    ("[B] fraction 8 digits with Z", "2026-12-02T15:04:05.12345678Z"),
    ("[A] fraction 6 digits no timezone", "2026-12-02T15:04:05.123456"),
    ("[Top-up 2026-12-04] fraction 7 digits no timezone", "2026-12-02T15:04:05.1234567"),
    ("[Top-up 2026-12-04] fraction 8 digits no timezone", "2026-12-02T15:04:05.12345678"),
    ("[B/T+] fraction 1 digit +02:00", "2026-12-02T15:04:05.1+02:00"),
    ("[B/T+] fraction 2 digits +02:00", "2026-12-02T15:04:05.12+02:00"),
    ("[F: R1] fraction 1 digit -05:00", "2026-12-02T15:04:05.1-05:00"),
    ("[F: R2] fraction 2 digits -05:00", "2026-12-02T15:04:05.12-05:00"),
    ("[F: R3 / A] fraction 3 digits -05:00", "2026-12-02T15:04:05.123-05:00"),
    ("[T+] offset +03:00", "2026-12-02T15:04:05+03:00"),
    ("[T+] offset +07:00", "2026-12-02T15:04:05+07:00"),
    ("[T+] offset +10:00", "2026-12-02T15:04:05+10:00"),
    ("[T+] offset +13:00", "2026-12-02T15:04:05+13:00"),
    ("[N] offset -00:00", "2026-12-02T15:04:05-00:00"),
    ("[N] offset -01:00", "2026-12-02T15:04:05-01:00"),
    ("[N] offset -12:00", "2026-12-02T15:04:05-12:00"),
    ("[A] offset minute 60 (+02:60)", "2026-12-02T15:04:05+02:60"),
    ("[B30] time-only 9-digit fraction", "15:04:05.123456789Z"),
];

/// Post-trial measured REFUSE rows on `dcterms:modified` (`[A]`, `[B]`, `[T+]`, `[N]`, `[F]`, `[M]`, `[Top-up 2026-12-04]`): 57 rows.
const COREPROP_POST_TRIAL_MODIFIED_REFUSES: &[(&str, &str, &str)] = &[
    // Nonexistent calendar dates (4)
    ("[B] century non-leap 1900-02-29 datetime", "1900-02-29T15:04:05Z", "calendar"),
    ("[B] non-leap 2025-02-29 datetime", "2025-02-29T15:04:05Z", "calendar"),
    ("[B3] non-leap 2025-02-29 date-only", "2025-02-29", "calendar"),
    ("[B] April 31 datetime", "2026-04-31T15:04:05Z", "calendar"),
    // Range / width (6)
    ("[B] hour 26", "2026-12-02T26:04:05Z", "time-range"),
    ("[B] second 61", "2026-12-02T15:04:61Z", "time-range"),
    ("[B] single-digit minute", "2026-12-02T15:4:05Z", "lexical"),
    ("[B] year-month 0000-01", "0000-01", "calendar"),
    ("[B] year-month 2026-00", "2026-00", "calendar"),
    ("[B] year-month 2026-13", "2026-13", "calendar"),
    // Fractions (13)
    ("[B] 10-digit fraction with Z", "2026-12-02T15:04:05.1234567890Z", "fraction"),
    ("[A/B] 7-digit fraction with lowercase z", "2026-12-02T15:04:05.1234567z", "timezone"),
    ("[A/B] 7-digit fraction with +25:00", "2026-12-02T15:04:05.1234567+25:00", "timezone"),
    ("[F: R4] 4-digit fraction -05:00", "2026-12-02T15:04:05.1234-05:00", "fraction"),
    ("[F: R5] 5-digit fraction -05:00", "2026-12-02T15:04:05.12345-05:00", "fraction"),
    ("[A] 6-digit fraction -05:00", "2026-12-02T15:04:05.123456-05:00", "fraction"),
    ("[Top-up 2026-12-04] 4-digit fraction +02:00", "2026-12-02T15:04:05.1234+02:00", "fraction"),
    ("[Top-up 2026-12-04] 5-digit fraction +02:00", "2026-12-02T15:04:05.12345+02:00", "fraction"),
    ("[Top-up 2026-12-04] 6-digit fraction +02:00", "2026-12-02T15:04:05.123456+02:00", "fraction"),
    ("[Top-up 2026-12-04] 7-digit fraction +02:00", "2026-12-02T15:04:05.1234567+02:00", "fraction"),
    ("[Top-up 2026-12-04] 8-digit fraction +02:00", "2026-12-02T15:04:05.12345678+02:00", "fraction"),
    ("[Top-up 2026-12-04] 6-digit fraction +02:60", "2026-12-02T15:04:05.123456+02:60", "fraction"),
    ("[Top-up 2026-12-04] 6-digit fraction +02:99", "2026-12-02T15:04:05.123456+02:99", "fraction"),
    // Offsets outside [-12:00, +13:00] (18)
    ("[M/F] offset +13:01", "2026-12-02T15:04:05+13:01", "timezone"),
    ("[M/F] offset +13:30", "2026-12-02T15:04:05+13:30", "timezone"),
    ("[M/F] offset +13:45", "2026-12-02T15:04:05+13:45", "timezone"),
    ("[M/F] offset +13:59", "2026-12-02T15:04:05+13:59", "timezone"),
    ("[T+] offset +14:00", "2026-12-02T15:04:05+14:00", "timezone"),
    ("[M/T+] offset +14:59", "2026-12-02T15:04:05+14:59", "timezone"),
    ("[B/A] offset +15:00", "2026-12-02T15:04:05+15:00", "timezone"),
    ("[B/A] offset +24:00", "2026-12-02T15:04:05+24:00", "timezone"),
    ("[B/A] offset +25:99", "2026-12-02T15:04:05+25:99", "timezone"),
    ("[B/A] offset +26:00", "2026-12-02T15:04:05+26:00", "timezone"),
    ("[M] offset -12:01", "2026-12-02T15:04:05-12:01", "timezone"),
    ("[M] offset -12:30", "2026-12-02T15:04:05-12:30", "timezone"),
    ("[M] offset -12:59", "2026-12-02T15:04:05-12:59", "timezone"),
    ("[N] offset -13:00", "2026-12-02T15:04:05-13:00", "timezone"),
    ("[M/N] offset -13:59", "2026-12-02T15:04:05-13:59", "timezone"),
    ("[N] offset -14:00", "2026-12-02T15:04:05-14:00", "timezone"),
    ("[N] offset -20:00", "2026-12-02T15:04:05-20:00", "timezone"),
    ("[B/A] offset -25:00", "2026-12-02T15:04:05-25:00", "timezone"),
    // Offset spellings (3)
    ("[B/A] compact offset +2500", "2026-12-02T15:04:05+2500", "timezone"),
    ("[B/A] 3-digit minute +02:100", "2026-12-02T15:04:05+02:100", "timezone"),
    ("[B/A] offset +99:99", "2026-12-02T15:04:05+99:99", "timezone"),
    // Reduced precision with timezone designator (6)
    ("[A/B] year-only + Z", "2026Z", "timezone"),
    ("[A/B] year-month + Z", "2026-12Z", "timezone"),
    ("[A/B] year-month + +02:00", "2026-12+02:00", "timezone"),
    ("[B25] date-only + +0200", "2026-12-02+0200", "timezone"),
    ("[A/B] date-only + lowercase z", "2026-12-02z", "timezone"),
    ("[B27] year-month + -05:00 tail", "2026-12-05:00", "timezone"),
    // Whitespace (5)
    ("[B31] embedded TAB after T", "2026-12-02T\t15:04:05Z", "whitespace"),
    ("[B32] leading TAB", "\t2026-12-02T15:04:05Z", "whitespace"),
    ("[B33] trailing TAB", "2026-12-02T15:04:05Z\t", "whitespace"),
    ("[A] newline-wrapped with indent", "\n  2026-12-02T15:04:05Z\n", "whitespace"),
    ("[A] single leading newline", "\n2026-12-02T15:04:05Z", "whitespace"),
    // Time-only malformed (2)
    ("[B28] time-only hour 25 +02:00", "25:04:05+02:00", "time-range"),
    ("[B29] time-only lowercase z", "15:04:05z", "timezone"),
];

/// `dcterms:created` measured OPEN rows (`[A §6]`): 6 rows.
const COREPROP_CREATED_OPENS: &[(&str, &str)] = &[
    ("[A §6] created canonical Z", "2026-12-02T15:04:05Z"),
    ("[A §6] created fractional seconds", "2026-12-02T15:04:05.123Z"),
    ("[A §6] created offset +02:00", "2026-12-02T15:04:05+02:00"),
    ("[A §6] created compact +0200", "2026-12-02T15:04:05+0200"),
    ("[A §6] created no timezone", "2026-12-02T15:04:05"),
    ("[A §6] created date-only", "2026-12-02"),
];

/// `dcterms:created` measured REFUSE rows (`[A §6]` 8 rows, with `[B34]`/`[B35]` confirming two, plus `[B36]`): 9 distinct rows.
const COREPROP_CREATED_REFUSES: &[(&str, &str, &str)] = &[
    ("[A §6 / B35] created bad hour 25", "2026-12-02T25:04:05Z", "time-range"),
    ("[A §6] created bad month 13", "2026-13-02T15:04:05Z", "calendar"),
    ("[A §6] created missing seconds", "2026-12-02T15:04Z", "lexical"),
    ("[A §6] created space separator", "2026-12-02 15:04:05Z", "lexical"),
    ("[A §6] created lowercase z", "2026-12-02T15:04:05z", "timezone"),
    ("[A §6] created UTC suffix", "2026-12-02T15:04:05UTC", "timezone"),
    ("[A §6] created empty", "", "empty"),
    ("[A §6 / B34] created garbage", "garbage", "lexical"),
    ("[B36] created 9-digit fraction", "2026-12-02T15:04:05.123456789Z", "fraction"),
];

/// `RESULTS2` measured OPEN rows on `dcterms:modified` (`[G87]`, `[G89]`): 2 rows.
const COREPROP_RESULTS2_MODIFIED_OPENS: &[(&str, &str)] =
    &[("[G87] G87-timeonly-offset", "15:04:05+02:00"), ("[G89] G89-timeonly-frac3", "15:04:05.123Z")];

/// `RESULTS2` measured OPEN rows on `dcterms:created` (`[G80]`): 1 row.
const COREPROP_RESULTS2_CREATED_OPENS: &[(&str, &str)] = &[("[G80] G80-cre-frac5", "2026-12-02T15:04:05.12345Z")];

/// `RESULTS2` measured REFUSE text rows on `dcterms:modified` (`[G01-G18]`, `[G20-G69]`, `[G88]`): 69 rows.
const COREPROP_RESULTS2_MODIFIED_REFUSES: &[(&str, &str, &str)] = &[
    // CAL (11)
    ("[G01] G01-cal-apr31-y2027", "2027-04-31T15:04:05Z", "calendar"),
    ("[G02] G02-cal-feb30-leap2024", "2024-02-30T15:04:05Z", "calendar"),
    ("[G03] G03-cal-feb30-y1999-t0", "1999-02-30T00:00:00Z", "calendar"),
    ("[G04] G04-cal-day32-jan2027", "2027-01-32T15:04:05Z", "calendar"),
    ("[G05] G05-cal-day32-apr", "2026-04-32T15:04:05Z", "calendar"),
    ("[G06] G06-cal-day00-jun2027", "2027-06-00T15:04:05Z", "calendar"),
    ("[G07] G07-cal-month00-y2027-d31", "2027-00-31T15:04:05Z", "calendar"),
    ("[G08] G08-cal-month13-y2027-t0", "2027-13-01T00:00:00Z", "calendar"),
    ("[G09] G09-cal-month13-d31-tmax", "2026-13-31T23:59:59Z", "calendar"),
    ("[G10] G10-cal-year0000-jun15", "0000-06-15T15:04:05Z", "calendar"),
    ("[G11] G11-cal-year0000-jan31-tmax", "0000-01-31T23:59:59Z", "calendar"),
    // CAL-A (7)
    ("[G12] G12-cala-feb29-y2026-dt", "2026-02-29T15:04:05Z", "calendar"),
    ("[G13] G13-cala-feb29-y2023-dt", "2023-02-29T23:59:59Z", "calendar"),
    ("[G14] G14-cala-feb29-y2100-dt", "2100-02-29T15:04:05Z", "calendar"),
    ("[G15] G15-cala-feb29-y1900-dateonly", "1900-02-29", "calendar"),
    ("[G16] G16-cala-feb29-y2026-dateonly", "2026-02-29", "calendar"),
    ("[G17] G17-cala-feb30-dateonly", "2026-02-30", "calendar"),
    ("[G18] G18-cala-apr31-dateonly", "2026-04-31", "calendar"),
    // CLK (6)
    ("[G20] G20-clk-hour25-t0", "2026-12-02T25:00:00Z", "time-range"),
    ("[G21] G21-clk-hour25-y2027-tmax", "2027-01-15T25:59:59Z", "time-range"),
    ("[G22] G22-clk-hour26-y2027-tmax", "2027-01-15T26:59:59Z", "time-range"),
    ("[G23] G23-clk-min60-variant", "2027-03-01T00:60:00Z", "time-range"),
    ("[G24] G24-clk-sec60-variant", "2027-03-01T00:00:60Z", "time-range"),
    ("[G25] G25-clk-sec61-variant", "2026-06-15T12:30:61Z", "time-range"),
    // FRAC-SYNTAX (4)
    ("[G26] G26-comma-1digit", "2026-12-02T15:04:05,1Z", "fraction"),
    ("[G27] G27-comma-2digit", "2026-12-02T15:04:05,12Z", "fraction"),
    ("[G28] G28-comma-4digit", "2026-12-02T15:04:05,1234Z", "fraction"),
    ("[G29] G29-comma-9digit", "2026-12-02T15:04:05,123456789Z", "fraction"),
    // TOZ (3)
    ("[G30] G30-timeonly-z-150406", "15:04:06z", "timezone"),
    ("[G31] G31-timeonly-z-000000", "00:00:00z", "timezone"),
    ("[G32] G32-timeonly-z-235959", "23:59:59z", "timezone"),
    // WS (4)
    ("[G33] G33-ws-nl-wrap-0sp", "\n2026-12-02T15:04:05Z\n", "whitespace"),
    ("[G34] G34-ws-nl-wrap-2sp", "\n  2026-12-02T15:04:05Z\n", "whitespace"),
    ("[G35] G35-ws-nl-wrap-4sp", "\n    2026-12-02T15:04:05Z\n", "whitespace"),
    ("[G36] G36-ws-nl-wrap-8sp", "\n        2026-12-02T15:04:05Z\n", "whitespace"),
    // FRAC-EXT (13)
    ("[G37] G37-frac7-negoffset", "2026-12-02T15:04:05.1234567-05:00", "fraction"),
    ("[G38] G38-frac8-negoffset", "2026-12-02T15:04:05.12345678-05:00", "fraction"),
    ("[G39] G39-frac9-posoffset", "2026-12-02T15:04:05.123456789+02:00", "fraction"),
    ("[G40] G40-frac9-negoffset", "2026-12-02T15:04:05.123456789-05:00", "fraction"),
    ("[G41] G41-frac3-lowerz", "2026-12-02T15:04:05.123z", "timezone"),
    ("[G42] G42-frac8-lowerz", "2026-12-02T15:04:05.12345678z", "timezone"),
    ("[G43] G43-frac1-offset25", "2026-12-02T15:04:05.1+25:00", "timezone"),
    ("[G44] G44-frac4-offset25", "2026-12-02T15:04:05.1234+25:00", "timezone"),
    ("[G45] G45-offset-2630", "2026-12-02T15:04:05+26:30", "timezone"),
    ("[G46] G46-offset-2639", "2026-12-02T15:04:05+26:39", "timezone"),
    ("[G47] G47-frac11-z", "2026-12-02T15:04:05.12345678901Z", "fraction"),
    ("[G48] G48-frac4-offset13", "2026-12-02T15:04:05.1234+13:00", "fraction"),
    ("[G49] G49-frac4-offsetneg12", "2026-12-02T15:04:05.1234-12:00", "fraction"),
    // RP (3)
    ("[G50] G50-ym-year0000-dec", "0000-12", "calendar"),
    ("[G51] G51-ym-month13-y1999", "1999-13", "calendar"),
    ("[G52] G52-ym-month00-y2027", "2027-00", "calendar"),
    // LEX (17)
    ("[G53] G53-lex-nosec-variant", "2027-01-31T23:59Z", "lexical"),
    ("[G54] G54-lex-space-leap", "2024-02-29 15:04:05Z", "lexical"),
    ("[G55] G55-lex-lowert-variant", "2027-06-30t00:00:00Z", "lexical"),
    ("[G56] G56-lex-basic-leap", "20240229T150405Z", "lexical"),
    ("[G57] G57-lex-nocolons-variant", "2027-01-01T150405Z", "lexical"),
    ("[G58] G58-lex-slash-variant", "2027/01/31T15:04:05Z", "lexical"),
    ("[G59] G59-lex-dot-leap", "2024.02.29T15:04:05Z", "lexical"),
    ("[G60] G60-lex-epoch-zeros", "0000000000", "lexical"),
    ("[G61] G61-lex-epoch-nines", "9999999999", "lexical"),
    ("[G62] G62-lex-us-leap", "02/29/2024", "lexical"),
    ("[G63] G63-lex-week-variant", "2027-W01-1", "lexical"),
    ("[G64] G64-lex-ordinal-leap366", "2024-366", "lexical"),
    ("[G65] G65-lex-year2-variant", "27-01-31T15:04:05Z", "lexical"),
    ("[G66] G66-lex-year5-variant", "12026-01-31T15:04:05Z", "lexical"),
    ("[G67] G67-lex-1digit-month-variant", "2027-1-31T15:04:05Z", "lexical"),
    ("[G68] G68-lex-1digit-hour-variant", "2027-12-31T5:04:05Z", "lexical"),
    ("[G69] G69-lex-1digit-minute-variant", "2027-01-31T23:5:59Z", "lexical"),
    // TO-EXT (1)
    ("[G88] G88-timeonly-comma-frac", "15:04:05,123Z", "fraction"),
];

/// `RESULTS2` measured REFUSE rows on `dcterms:created` (`[G70-G79]`, `[G81]`): 11 rows.
const COREPROP_RESULTS2_CREATED_REFUSES: &[(&str, &str, &str)] = &[
    ("[G70] G70-cre-hour25-t0", "2026-12-02T25:00:00Z", "time-range"),
    ("[G71] G71-cre-hour25-variant", "2027-01-15T25:59:59Z", "time-range"),
    ("[G72] G72-cre-hour25-leap", "2024-02-29T25:30:30Z", "time-range"),
    ("[G73] G73-cre-month13-variant", "2027-13-01T00:00:00Z", "calendar"),
    ("[G74] G74-cre-month13-d31-tmax", "2026-13-31T23:59:59Z", "calendar"),
    ("[G75] G75-cre-month13-y1999", "1999-13-15T12:00:00Z", "calendar"),
    ("[G76] G76-cre-nosec-variant", "2027-01-31T23:59Z", "lexical"),
    ("[G77] G77-cre-space-leap", "2024-02-29 15:04:05Z", "lexical"),
    ("[G78] G78-cre-lowerz-variant", "2027-01-31T23:59:59z", "timezone"),
    ("[G79] G79-cre-utc-variant", "2024-02-29T00:00:00UTC", "timezone"),
    ("[G81] G81-cre-leading-space", " 2026-12-02T15:04:05Z", "whitespace"),
];

/// `RESULTS3` measured OPEN rows on `dcterms:modified` (`[H12]`): 1 row.
const COREPROP_RESULTS3_MODIFIED_OPENS: &[(&str, &str)] = &[("[H12] H12-frac9-notz", "2026-12-02T15:04:05.123456789")];

/// `RESULTS3` measured OPEN rows on `dcterms:created` (`[H27-H29]`): 3 rows.
const COREPROP_RESULTS3_CREATED_OPENS: &[(&str, &str)] = &[
    ("[H27] H27-cre-frac6-z", "2026-12-02T15:04:05.123456Z"),
    ("[H28] H28-cre-frac7-z", "2026-12-02T15:04:05.1234567Z"),
    ("[H29] H29-cre-frac8-z", "2026-12-02T15:04:05.12345678Z"),
];

/// `RESULTS3` measured REFUSE rows on `dcterms:modified` (`[H01-H11]`, `[H13-H21]`): 20 rows.
const COREPROP_RESULTS3_MODIFIED_REFUSES: &[(&str, &str, &str)] = &[
    // FRAC-Z (5)
    ("[H01] H01-frac10-z", "2026-12-02T15:04:05.1234567890Z", "fraction"),
    ("[H02] H02-frac11-z", "2026-12-02T15:04:05.12345678901Z", "fraction"),
    ("[H03] H03-frac12-z", "2026-12-02T15:04:05.123456789012Z", "fraction"),
    ("[H04] H04-frac13-z", "2026-12-02T15:04:05.1234567890123Z", "fraction"),
    ("[H05] H05-frac16-z", "2026-12-02T15:04:05.1234567890123456Z", "fraction"),
    // FRAC-POS (3)
    ("[H06] H06-frac10-posoffset", "2026-12-02T15:04:05.1234567890+02:00", "fraction"),
    ("[H07] H07-frac11-posoffset", "2026-12-02T15:04:05.12345678901+02:00", "fraction"),
    ("[H08] H08-frac16-posoffset", "2026-12-02T15:04:05.1234567890123456+02:00", "fraction"),
    // FRAC-NEG (3)
    ("[H09] H09-frac10-negoffset", "2026-12-02T15:04:05.1234567890-05:00", "fraction"),
    ("[H10] H10-frac11-negoffset", "2026-12-02T15:04:05.12345678901-05:00", "fraction"),
    ("[H11] H11-frac16-negoffset", "2026-12-02T15:04:05.1234567890123456-05:00", "fraction"),
    // FRAC-NOTZ (2)
    ("[H13] H13-frac10-notz", "2026-12-02T15:04:05.1234567890", "fraction"),
    ("[H14] H14-frac16-notz", "2026-12-02T15:04:05.1234567890123456", "fraction"),
    // FRAC-LOWZ (4)
    ("[H15] H15-frac1-lowerz", "2026-12-02T15:04:05.1z", "timezone"),
    ("[H16] H16-frac2-lowerz", "2026-12-02T15:04:05.12z", "timezone"),
    ("[H17] H17-frac9-lowerz", "2026-12-02T15:04:05.123456789z", "timezone"),
    ("[H18] H18-frac16-lowerz", "2026-12-02T15:04:05.1234567890123456z", "timezone"),
    // FRAC-TOCOMMA (3)
    ("[H19] H19-timeonly-comma-1digit", "15:04:05,1Z", "fraction"),
    ("[H20] H20-timeonly-comma-2digit", "15:04:05,12Z", "fraction"),
    ("[H21] H21-timeonly-comma-9digit", "15:04:05,123456789Z", "fraction"),
];

/// `RESULTS3` measured REFUSE rows on `dcterms:created` (`[H22-H26]`): 5 rows.
const COREPROP_RESULTS3_CREATED_REFUSES: &[(&str, &str, &str)] = &[
    ("[H22] H22-cre-leading-tab", "\t2026-12-02T15:04:05Z", "whitespace"),
    ("[H23] H23-cre-trailing-space", "2026-12-02T15:04:05Z ", "whitespace"),
    ("[H24] H24-cre-leading-newline", "\n2026-12-02T15:04:05Z", "whitespace"),
    ("[H25] H25-cre-trailing-newline", "2026-12-02T15:04:05Z\n", "whitespace"),
    ("[H26] H26-cre-leading-space-ctrl", " 2026-12-02T15:04:05Z", "whitespace"),
];

/// Every non-numbered tag allowed by the campaign tag legend above.
const DOCUMENTED_CAMPAIGN_TAGS: &[&str] = &[
    "T",
    "A",
    "A §6",
    "A §6 / B34",
    "A §6 / B35",
    "A/B",
    "B",
    "B/A",
    "B/T+",
    "B3",
    "B10-control",
    "B25",
    "B27",
    "B28",
    "B29",
    "B30",
    "B31",
    "B32",
    "B33",
    "B36",
    "T+",
    "N",
    "F: R1",
    "F: R2",
    "F: R3 / A",
    "F: R4",
    "F: R5",
    "M",
    "M/F",
    "M/T+",
    "M/N",
    "Top-up 2026-12-04",
    "CTRL",
];

const COREPROP_RESULTS2_PREC_LABELS: [&str; 5] = [
    "[G82] G82-prec-long300-nochild",
    "[G83] G83-prec-long300-child",
    "[G84] G84-prec-canon-child",
    "[G85] G85-prec-child-only",
    "[G86] G86-prec-longtail",
];

fn extract_campaign_tag(label: &str) -> &str {
    label
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(tag, _)| tag)
        .unwrap_or_else(|| panic!("missing bracketed campaign/fixture ID on {label:?}"))
}

fn is_exact_two_digit_tag(tag: &str, prefix: u8, lo: u8, hi: u8) -> bool {
    let b = tag.as_bytes();
    if b.len() != 3 || b[0] != prefix || !b[1].is_ascii_digit() || !b[2].is_ascii_digit() {
        return false;
    }
    let n = (b[1] - b'0') * 10 + (b[2] - b'0');
    (lo..=hi).contains(&n)
}

fn assert_documented_campaign_tag(label: &str) {
    let tag = extract_campaign_tag(label);
    let is_numbered_g = is_exact_two_digit_tag(tag, b'G', 1, 89) && tag != "G19";
    let is_numbered_h = is_exact_two_digit_tag(tag, b'H', 1, 29);
    assert!(is_numbered_g || is_numbered_h || DOCUMENTED_CAMPAIGN_TAGS.contains(&tag), "undocumented campaign/fixture tag [{tag}] on {label:?}");
}

fn assert_unique_exact_tags<'a>(labels: impl IntoIterator<Item = &'a str>, prefix: u8, lo: u8, hi: u8, exclude: Option<&str>, expected: usize) {
    let mut seen = std::collections::BTreeSet::new();
    for label in labels {
        let tag = extract_campaign_tag(label);
        assert!(is_exact_two_digit_tag(tag, prefix, lo, hi) && exclude != Some(tag), "invalid campaign tag [{tag}] on {label:?}");
        assert!(seen.insert(tag), "duplicate campaign tag [{tag}] on {label:?}");
    }
    assert_eq!(seen.len(), expected);
}

fn assert_coreprop_opens(rows: &[(&str, &str)], build_xml: impl Fn(&str) -> String) {
    for &(label, val) in rows {
        assert_documented_campaign_tag(label);
        let report = validate(&doc_with_core_xml(&build_xml(val)));
        assert_eq!(report.verdict, Verdict::Pass, "OPENS {label} ({val:?}): {report:?}");
        assert!(report.findings.is_empty(), "OPENS {label} ({val:?}): {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "OPENS {label}");
    }
}

fn assert_coreprop_refuses(rows: &[(&str, &str, &str)], carrier_seg: &str, build_xml: impl Fn(&str) -> String) {
    for &(label, val, reason_leaf) in rows {
        assert_documented_campaign_tag(label);
        let report = validate(&doc_with_core_xml(&build_xml(val)));
        assert_eq!(report.verdict, Verdict::Fail, "REFUSES {label} ({val:?}): {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!(f.severity, Severity::Error, "REFUSES {label}");
        assert_eq!(f.evidence, Evidence::Observed, "REFUSES {label}");
        let prefix = format!("coreprops/{carrier_seg}/{reason_leaf}:");
        assert!(f.message.starts_with(&prefix), "REFUSES {label}: expected prefix {prefix:?}, got {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "REFUSES {label}");
    }
}

fn assert_coreprop_measured_row_counts() {
    assert_eq!(COREPROP_TRIAL_OPENS.len(), 16);
    assert_eq!(COREPROP_TRIAL_REFUSES.len(), 45);
    assert_eq!(COREPROP_TRIAL_OPENS.len() + COREPROP_TRIAL_REFUSES.len(), 61);
    assert_eq!(COREPROP_POST_TRIAL_MODIFIED_OPENS.len(), 24);
    assert_eq!(COREPROP_POST_TRIAL_MODIFIED_REFUSES.len(), 57);
    assert_eq!(COREPROP_CREATED_OPENS.len(), 6);
    assert_eq!(COREPROP_CREATED_REFUSES.len(), 9);
    let package_level_rows = 3; // [B37], [B38], [B39]
    let round1_total = COREPROP_TRIAL_OPENS.len()
        + COREPROP_TRIAL_REFUSES.len()
        + COREPROP_POST_TRIAL_MODIFIED_OPENS.len()
        + COREPROP_POST_TRIAL_MODIFIED_REFUSES.len()
        + COREPROP_CREATED_OPENS.len()
        + COREPROP_CREATED_REFUSES.len()
        + package_level_rows;
    assert_eq!(round1_total, 160);

    assert_eq!(COREPROP_RESULTS2_MODIFIED_OPENS.len(), 2);
    assert_eq!(COREPROP_RESULTS2_CREATED_OPENS.len(), 1);
    assert_eq!(COREPROP_RESULTS2_MODIFIED_REFUSES.len(), 69);
    assert_eq!(COREPROP_RESULTS2_CREATED_REFUSES.len(), 11);
    let prec_rows = COREPROP_RESULTS2_PREC_LABELS.len();
    let round2_cells = COREPROP_RESULTS2_MODIFIED_OPENS.len()
        + COREPROP_RESULTS2_CREATED_OPENS.len()
        + COREPROP_RESULTS2_MODIFIED_REFUSES.len()
        + COREPROP_RESULTS2_CREATED_REFUSES.len()
        + prec_rows;
    assert_eq!(round2_cells, 88);
    assert_unique_exact_tags(
        COREPROP_RESULTS2_MODIFIED_OPENS
            .iter()
            .chain(COREPROP_RESULTS2_CREATED_OPENS)
            .map(|&(label, _)| label)
            .chain(COREPROP_RESULTS2_MODIFIED_REFUSES.iter().chain(COREPROP_RESULTS2_CREATED_REFUSES).map(|&(label, _, _)| label))
            .chain(COREPROP_RESULTS2_PREC_LABELS),
        b'G',
        1,
        89,
        Some("G19"),
        88,
    );

    assert_eq!(COREPROP_RESULTS3_MODIFIED_OPENS.len(), 1);
    assert_eq!(COREPROP_RESULTS3_CREATED_OPENS.len(), 3);
    assert_eq!(COREPROP_RESULTS3_MODIFIED_REFUSES.len(), 20);
    assert_eq!(COREPROP_RESULTS3_CREATED_REFUSES.len(), 5);
    let round3_cells = COREPROP_RESULTS3_MODIFIED_OPENS.len()
        + COREPROP_RESULTS3_CREATED_OPENS.len()
        + COREPROP_RESULTS3_MODIFIED_REFUSES.len()
        + COREPROP_RESULTS3_CREATED_REFUSES.len();
    assert_eq!(round3_cells, 29);
    assert_unique_exact_tags(
        COREPROP_RESULTS3_MODIFIED_OPENS
            .iter()
            .chain(COREPROP_RESULTS3_CREATED_OPENS)
            .map(|&(label, _)| label)
            .chain(COREPROP_RESULTS3_MODIFIED_REFUSES.iter().chain(COREPROP_RESULTS3_CREATED_REFUSES).map(|&(label, _, _)| label)),
        b'H',
        1,
        29,
        None,
        29,
    );
    assert_eq!(round1_total + round2_cells + round3_cells, 277);
}

fn assert_coreprop_prec_and_package_rows() {
    let digits_300 = "1".repeat(300);
    let prec_cases: &[(&str, String, &str)] = &[
        (COREPROP_RESULTS2_PREC_LABELS[0], digits_300.clone(), "overlong"),
        (COREPROP_RESULTS2_PREC_LABELS[1], format!("{digits_300}<probe:child/>"), "nested-child"),
        (COREPROP_RESULTS2_PREC_LABELS[2], "2026-12-02T15:04:05Z<probe:child/>".to_string(), "nested-child"),
        (COREPROP_RESULTS2_PREC_LABELS[3], "<probe:child/>".to_string(), "nested-child"),
        (COREPROP_RESULTS2_PREC_LABELS[4], format!("2026-12-02T15:04:05Z{}", "1".repeat(260)), "overlong"),
    ];
    assert_eq!(prec_cases.len(), 5);
    for (label, inner, reason_leaf) in prec_cases {
        assert_documented_campaign_tag(label);
        let report = validate(&doc_with_core_xml(&core_xml_with_modified_probe(inner)));
        assert_eq!(report.verdict, Verdict::Fail, "PREC {label}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "PREC {label}");
        let prefix = format!("coreprops/dcterms-modified/{reason_leaf}:");
        assert!(f.message.starts_with(&prefix), "PREC {label}: expected {prefix:?}, got {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "PREC {label}");
    }

    // [B37] Duplicate dcterms:modified: canonical first sibling does not clear refused second sibling.
    let dup_modified = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let b37 = validate(&doc_with_core_xml(dup_modified));
    assert_eq!(b37.verdict, Verdict::Fail, "[B37]: {b37:?}");
    let f = assert_finding(&b37, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
    assert!(b37.checks_run.contains(&"COREPROP-TIMESTAMP"));

    // [B38] Unlinked core-properties lookalike alongside real linked canonical core.xml is ignored.
    let mut b38_doc = doc_with_core_xml(&core_xml_with_modified("2026-12-02T15:04:05Z"));
    b38_doc.add_with_override("docProps/unlinked-core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
    let b38 = validate(&b38_doc);
    assert_eq!(b38.verdict, Verdict::Pass, "[B38]: {b38:?}");
    assert!(b38.findings.is_empty(), "[B38]: {:?}", b38.findings);
    assert!(b38.checks_run.contains(&"COREPROP-TIMESTAMP"), "[B38]");

    // [B39] Unlinked core-properties lookalike as only candidate (no package relationship) is ignored.
    let mut b39_doc = Doc::minimal();
    b39_doc.add_with_override("docProps/unlinked-core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
    let b39 = validate(&b39_doc);
    assert_eq!(b39.verdict, Verdict::Pass, "[B39]: {b39:?}");
    assert!(b39.findings.is_empty(), "[B39]: {:?}", b39.findings);
    assert!(!b39.checks_run.contains(&"COREPROP-TIMESTAMP"), "[B39] must not claim check ran");
}

#[test]
fn coreprop_timestamp_exact_measured_table_end_to_end() {
    assert_coreprop_measured_row_counts();

    assert_coreprop_opens(COREPROP_TRIAL_OPENS, core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_TRIAL_REFUSES, "dcterms-modified", core_xml_with_modified);
    assert_coreprop_opens(COREPROP_POST_TRIAL_MODIFIED_OPENS, core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_POST_TRIAL_MODIFIED_REFUSES, "dcterms-modified", core_xml_with_modified);

    assert_coreprop_opens(COREPROP_CREATED_OPENS, core_xml_with_created);
    assert_coreprop_refuses(COREPROP_CREATED_REFUSES, "dcterms-created", core_xml_with_created);

    assert_coreprop_opens(&[("[CTRL] control-canon", "2026-12-02T15:04:05Z")], core_xml_with_modified);
    assert_coreprop_opens(COREPROP_RESULTS2_MODIFIED_OPENS, core_xml_with_modified);
    assert_coreprop_opens(COREPROP_RESULTS2_CREATED_OPENS, core_xml_with_created);
    assert_coreprop_refuses(COREPROP_RESULTS2_MODIFIED_REFUSES, "dcterms-modified", core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_RESULTS2_CREATED_REFUSES, "dcterms-created", core_xml_with_created);

    assert_coreprop_opens(COREPROP_RESULTS3_MODIFIED_OPENS, core_xml_with_modified);
    assert_coreprop_opens(COREPROP_RESULTS3_CREATED_OPENS, core_xml_with_created);
    assert_coreprop_refuses(COREPROP_RESULTS3_MODIFIED_REFUSES, "dcterms-modified", core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_RESULTS3_CREATED_REFUSES, "dcterms-created", core_xml_with_created);

    assert_coreprop_prec_and_package_rows();
}

#[test]
fn coreprop_timestamp_abstains_outside_measured_table() {
    let unmeasured_modified = [
        "2026-06-31T15:04:05Z",
        "2026-14-02T15:04:05Z",
        "2026-12-33T15:04:05Z",
        "2026-12-02T27:04:05Z",
        "2026-12-02T15:61:05Z",
        "2026-12-02T15:04:62Z",
        "2026-12-02T25:04:05+02:00",
        "2026-12-02T15:04:05.",
        "2026-12-02T15:04:05.abcZ",
        "2026-12-02T15:04:05+0500",
        "2026-12-02T15:04:05-0500",
        "2026-12-02T15:04:05+",
        "2026-12-02T15:04:05+5:00",
        "2026-12-02T15:04:05-2:00",
        "2026-12-02T15:04:05+02:",
        "2026-12-02T15:04:05+02:0",
        "2026-12-02T15:04:05\u{2212}05:00",
        "2026-12-02T15:04:05+27:00",
        "2026-12-02T15:04:05-26:00",
        "2026+02:00",
        "2026z",
        "2026-12z",
        "2026-12+0200",
        "2026-12-02-05:00",
        "15:04:05",
        "25:04:05Z",
        "&#13;\n2026-12-02T15:04:05Z", // character-data CR+LF (physical \r\n normalizes to measured LF)
        "2026-12-02T15:04:05Z\n",
        "2026-12-02T15:04:05Z\r",
        "2026-12-02\t15:04:05Z",
        "\u{00A0}2026-12-02T15:04:05Z",
        " 2026-12-02T15:04:05+02:00",
        " 2026-12-02T25:04:05Z",
        " 2026-12-02",
        "not-a-timestamp",
        "N/A",
    ];
    for val in unmeasured_modified {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Pass, "unmeasured modified {val:?}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "unmeasured modified {val:?}: {:?}", report.findings);
        assert_eq!(
            report.coverage_notes,
            vec!["docProps/core.xml contains a dcterms:modified value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for that value".to_string()],
            "unmeasured modified {val:?}: {:?}",
            report.coverage_notes
        );
    }

    let unmeasured_created = [
        "2026-12-02T24:00:00Z",
        "2026-12-02T15:04:60Z",
        "2026-12-02T15:04:05+25:00",
        "2026-12-02T15:04:05+14:00",
        "2026-12-02T15:04:05GMT",
        "2026-12-02T15:04:05,123Z",
        "&#13;\n2026-12-02T15:04:05Z", // character-data CR+LF (physical \r\n normalizes to measured LF)
        "\u{00A0}2026-12-02T15:04:05Z",
        "2026-12-02Z",
        "2025-02-29",
        "2026-12-02T15:04:05.1234Z",
        "2026-12-02T15:04:05.1234567890Z",
        "2026-12-02T15:04:05.1234+02:00",
        "   ",
        "2026-12-02T15:04:05Z\t",
        "2026-12-02T\t15:04:05Z",
        "2026-12-02\t15:04:05Z",
        "\n  2026-12-02T15:04:05Z\n",
    ];
    for val in unmeasured_created {
        let report = validate(&doc_with_core_xml(&core_xml_with_created(val)));
        assert_eq!(report.verdict, Verdict::Pass, "unmeasured created {val:?}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "unmeasured created {val:?}: {:?}", report.findings);
        assert_eq!(
            report.coverage_notes,
            vec!["docProps/core.xml contains a dcterms:created value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for that value".to_string()],
            "unmeasured created {val:?}: {:?}",
            report.coverage_notes
        );
    }
}

#[test]
fn coreprop_timestamp_truncated_and_structural_shapes_match_measured_boundaries() {
    for measured_overlong in ["1".repeat(300), format!("2026-12-02T15:04:05Z{}", "1".repeat(260))] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(&measured_overlong)));
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
        assert!(f.message.starts_with("coreprops/dcterms-modified/overlong:"), "{:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");
    }

    // Unmeasured values lost to the 256-byte capture cap abstain with Incomplete coverage instead
    // of manufacturing an Observed overlong refusal from the scanner limit.
    for unmeasured_oversized in [" ".repeat(300), format!("2026-12-02T15:04:05Z{}", "x".repeat(300))] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(&unmeasured_oversized)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");
        assert_abstain_note("unmeasured oversized modified", &report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    }

    for (label, inner, expected_detail) in [
        ("created oversized", "1".repeat(300), "exceeds the capture budget"),
        ("created oversized + child", format!("{}<probe:child/>", "1".repeat(300)), "exceeds the capture budget"),
        ("created nested child", "2026-12-02T15:04:05Z<probe:child/>".to_string(), "contains a nested child element"),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_created_probe(&inner)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:created", expected_detail);
    }
}

#[test]
fn coreprop_timestamp_carriers_xml_features_and_self_closing_empty() {
    let core_out_of_scope = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
        r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dc:description>garbage</dc:description>"#,
        r#"<cp:lastPrinted>2026-12-02T25:04:05Z</cp:lastPrinted>"#,
        r#"<dcterms:modified>2026-12-02T25:04:05Z</dcterms:modified>"#,
        r#"<dcterms:modified xsi:type="dc:other">2026-12-02T25:04:05Z</dcterms:modified>"#,
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let mut doc = doc_with_core_xml(core_out_of_scope);
    doc.set_document(r#"<w:p><w:ins w:id="1" w:author="A" w:date="2026-12-02T25:04:05Z"><w:r><w:t>x</w:t></w:r></w:ins></w:p>"#);
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(!has(&report, "COREPROP-TIMESTAMP"), "{:?}", report.findings);

    let self_closing = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF"/>"#,
        r#"</cp:coreProperties>"#,
    );
    let report = validate(&doc_with_core_xml(self_closing));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert!(f.message.starts_with("coreprops/dcterms-modified/empty:"), "{:?}", f.message);

    let custom_prefixes = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<p:coreProperties xmlns:p="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:x="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<modified xmlns="http://purl.org/dc/terms/" x:type="W3CDTF">2026-12-02T25:04:05Z</modified>"#,
        r#"</p:coreProperties>"#,
    );
    let report = validate(&doc_with_core_xml(custom_prefixes));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert!(f.message.starts_with("coreprops/dcterms-modified/time-range:"), "{:?}", f.message);

    let char_ref_ok = core_xml_with_modified("&#x32;026-12-02T15:04:05Z");
    assert_eq!(validate(&doc_with_core_xml(&char_ref_ok)).verdict, Verdict::Pass);
    let cdata_bad = core_xml_with_modified("<![CDATA[2026-12-02T25:04:05Z]]>");
    let report = validate(&doc_with_core_xml(&cdata_bad));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
}

#[test]
fn coreprop_timestamp_xsi_type_trims_xml_space_only_and_uses_attr_value_taint() {
    let make_core = |xsi_type: &str, value: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="{}">{}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            xsi_type, value
        )
    };

    for xsi_type in ["&#xA0;dcterms:W3CDTF", "dcterms:W3CDTF&#xA0;", "&#x2003;dcterms:W3CDTF"] {
        let report = validate(&doc_with_core_xml(&make_core(xsi_type, "garbage")));
        assert_eq!(report.verdict, Verdict::Pass, "non-XML whitespace in xsi:type={xsi_type:?}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "xsi:type={xsi_type:?}: {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "xsi:type={xsi_type:?}: {report:?}");
    }

    for xsi_type in [" dcterms:W3CDTF ", "\t\r\ndcterms:W3CDTF\t ", "&#x9;&#xA;dcterms:W3CDTF&#xD; ", "dcterms:&#x57;3CDTF"] {
        let report = validate(&doc_with_core_xml(&make_core(xsi_type, "garbage")));
        assert_eq!(report.verdict, Verdict::Fail, "XML-space/char-ref xsi:type={xsi_type:?}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
        assert!(f.message.starts_with("coreprops/dcterms-modified/lexical:"), "{:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");
    }

    // Entity-obscured `xsi:type` in a DOCTYPE-bearing core part fails closed via `AttrValue::operative()`
    // (no fabricated COREPROP-TIMESTAMP finding and COREPROP-TIMESTAMP withheld from checks_run).
    let entity_xsi_core = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "dcterms:W3CDTF">]>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="&t;">garbage</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let entity_report = validate(&doc_with_core_xml(entity_xsi_core));
    assert!(!has(&entity_report, "COREPROP-TIMESTAMP"), "{entity_report:?}");
    assert!(!entity_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{entity_report:?}");
}

#[test]
fn coreprop_timestamp_no_timezone_fraction_cliff_is_ten_digits() {
    let open_notz_9 = validate(&doc_with_core_xml(&core_xml_with_modified("2026-12-02T15:04:05.123456789")));
    assert_eq!(open_notz_9.verdict, Verdict::Pass, "[H12]: {open_notz_9:?}");
    assert!(open_notz_9.findings.is_empty(), "[H12]: {:?}", open_notz_9.findings);
    assert!(open_notz_9.checks_run.contains(&"COREPROP-TIMESTAMP"), "[H12]");

    for (id, val) in [("[H13]", "2026-12-02T15:04:05.1234567890"), ("[H14]", "2026-12-02T15:04:05.1234567890123456")] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Fail, "{id}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{id}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/fraction:"), "{id}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{id}");
    }
}

#[test]
fn coreprop_timestamp_non_ascii_abstains_without_panicking() {
    let inputs = [
        "2026-12-0\u{00E9}Z",
        "202\u{00E9}-13-02T15:04:05Z",
        "2026-12-02T15:04:0\u{00E9}Z",
        "\u{2603}\u{2603}\u{2603}\u{2603}\u{2603}\u{2603}ab",
        "2026-12-02T15:04:05\u{2212}05:00",
    ];
    for val in inputs {
        for xml in [core_xml_with_modified(val), core_xml_with_created(val)] {
            let report = validate(&doc_with_core_xml(&xml));
            assert_eq!(report.verdict, Verdict::Pass, "non-ASCII {val:?}: {report:?}");
            assert!(!has(&report, "COREPROP-TIMESTAMP"), "non-ASCII {val:?}: {:?}", report.findings);
            assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "non-ASCII {val:?}");
        }
    }

    let overlong_unicode = "\u{00E9}".repeat(130);
    let mod_report = validate(&doc_with_core_xml(&core_xml_with_modified(&overlong_unicode)));
    assert_eq!(mod_report.verdict, Verdict::Incomplete, "overlong non-ASCII modified must abstain: {mod_report:?}");
    assert!(!has(&mod_report, "COREPROP-TIMESTAMP"), "{:?}", mod_report.findings);
    assert!(!mod_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{mod_report:?}");
    assert_abstain_note("overlong non-ASCII modified", &mod_report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");

    let cre_report = validate(&doc_with_core_xml(&core_xml_with_created(&overlong_unicode)));
    assert_eq!(cre_report.verdict, Verdict::Incomplete, "overlong non-ASCII created: {cre_report:?}");
    assert!(!cre_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{cre_report:?}");
}

#[test]
fn coreprop_timestamp_out_of_window_dot_fraction_offsets_refuse() {
    let control = validate(&doc_with_core_xml(&core_xml_with_modified("2026-12-02T15:04:05.1+05:00")));
    assert_eq!(control.verdict, Verdict::Pass, "clean control: {control:?}");
    assert!(control.findings.is_empty(), "clean control: {:?}", control.findings);
    assert!(control.checks_run.contains(&"COREPROP-TIMESTAMP"));

    for val in [
        "2026-12-02T15:04:05.1+12:61",
        "2026-12-02T15:04:05.1+13:01",
        "2026-12-02T15:04:05.1+13:60",
        "2026-12-02T15:04:05.1+13:61",
        "2026-12-02T15:04:05.1+14:00",
        "2026-12-02T15:04:05.1234+14:00",
        "2026-12-02T15:04:05.1+14:01",
        "2026-12-02T15:04:05.1+15:00",
        "2026-12-02T15:04:05.1-12:01",
        "2026-12-02T15:04:05.1-12:61",
        "2026-12-02T15:04:05.1-13:00",
        "2026-12-02T15:04:05.1-13:61",
        "2026-12-02T15:04:05.1-14:00",
        "2026-12-02T15:04:05.1234-14:00",
        "2026-12-02T15:04:05.1-14:01",
        "2026-12-02T15:04:05.1-15:00",
        "2026-12-02T15:04:05.1+24:59",
        "2026-12-02T15:04:05.1-24:59",
        "2026-12-02T15:04:05.1+24:60",
        "2026-12-02T15:04:05.1-24:60",
        "2026-12-02T15:04:05.1+25:00",
        "2026-12-02T15:04:05.12+25:00",
        "2026-12-02T15:04:05.123+25:00",
        "2026-12-02T15:04:05.1234+25:00",
        "2026-12-02T15:04:05.12345+25:00",
        "2026-12-02T15:04:05.1234567+25:00",
        "2026-12-02T15:04:05.12345678+25:00",
        "2026-12-02T15:04:05.1+25:01",
        "2026-12-02T15:04:05.1+25:61",
        "2026-12-02T15:04:05.1+26:39",
        "2026-12-02T15:04:05.1+26:40",
        "2026-12-02T15:04:05.1+99:99",
        "2026-12-02T15:04:05.1-25:00",
        "2026-12-02T15:04:05.1-25:01",
        "2026-12-02T15:04:05.1-26:39",
        "2026-12-02T15:04:05.1-99:99",
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Fail, "{val}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{val}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/timezone:"), "{val}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{val}");
    }
}

#[test]
fn coreprop_timestamp_results6_dot_fraction_window_edges() {
    for (id, val) in [
        ("[RESULTS6 H01]", "2016-01-01T00:00:00.1-12:00"),
        ("[RESULTS6 H06]", "2016-01-01T00:00:00.1+13:00"),
        ("[RESULTS6 H07]", "2016-01-01T00:00:00.1+12:60"),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Pass, "{id} ({val}): {report:?}");
        assert!(report.findings.is_empty(), "{id} ({val}): {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{id}");
    }

    for (id, val) in [
        ("[RESULTS6 H02]", "2016-01-01T00:00:00.1-12:01"),
        ("[RESULTS6 H03]", "2016-01-01T00:00:00.1-11:61"),
        ("[RESULTS6 H04]", "2016-01-01T00:00:00.1-12:59"),
        ("[RESULTS6 H05]", "2016-01-01T00:00:00.1-12:60"),
        ("[RESULTS6 H08]", "2016-01-01T00:00:00.1+12:61"),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Fail, "{id} ({val}): {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{id}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/timezone:"), "{id} ({val}): {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{id}");
    }
}

#[test]
fn coreprop_timestamp_anchored_calibration_fixtures() {
    let control = validate_bytes(include_bytes!("../../corpus/calibration/30-coreprop-timestamp-control.docx"));
    assert_eq!(control.verdict, Verdict::Pass, "control: {control:?}");
    assert!(control.findings.is_empty(), "control: {:?}", control.findings);
    assert!(control.checks_run.contains(&"COREPROP-TIMESTAMP"), "control: {control:?}");

    let defect_fixtures: &[(&str, &[u8], &str)] = &[
        (
            "31-coreprop-modified-frac10-z.docx",
            include_bytes!("../../corpus/calibration/31-coreprop-modified-frac10-z.docx"),
            "coreprops/dcterms-modified/fraction:",
        ),
        (
            "32-coreprop-modified-frac4-offset.docx",
            include_bytes!("../../corpus/calibration/32-coreprop-modified-frac4-offset.docx"),
            "coreprops/dcterms-modified/fraction:",
        ),
        (
            "33-coreprop-modified-frac1-neg1201.docx",
            include_bytes!("../../corpus/calibration/33-coreprop-modified-frac1-neg1201.docx"),
            "coreprops/dcterms-modified/timezone:",
        ),
        (
            "34-coreprop-modified-frac1-pos1261.docx",
            include_bytes!("../../corpus/calibration/34-coreprop-modified-frac1-pos1261.docx"),
            "coreprops/dcterms-modified/timezone:",
        ),
        (
            "35-coreprop-modified-lowerz.docx",
            include_bytes!("../../corpus/calibration/35-coreprop-modified-lowerz.docx"),
            "coreprops/dcterms-modified/timezone:",
        ),
        (
            "36-coreprop-modified-tab-leading.docx",
            include_bytes!("../../corpus/calibration/36-coreprop-modified-tab-leading.docx"),
            "coreprops/dcterms-modified/whitespace:",
        ),
        (
            "37-coreprop-created-frac9.docx",
            include_bytes!("../../corpus/calibration/37-coreprop-created-frac9.docx"),
            "coreprops/dcterms-created/fraction:",
        ),
    ];

    for &(name, bytes, expected_prefix) in defect_fixtures {
        let report = validate_bytes(bytes);
        assert_eq!(report.verdict, Verdict::Fail, "{name}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{name}: expected isolated single finding, got {:?}", report.findings);
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{name}");
        assert!(f.message.starts_with(expected_prefix), "{name}: expected prefix {expected_prefix:?}, got {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{name}: {report:?}");
    }
}

/// Rewrite one named member inside a raw `.docx` ZIP archive while preserving all other members.
fn rewrite_zip_member(archive_bytes: &[u8], target_name: &str, mut transform: impl FnMut(Vec<u8>) -> Vec<u8>) -> Vec<u8> {
    let mut reader = zip::ZipArchive::new(Cursor::new(archive_bytes)).expect("valid zip");
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut replaced = false;
    for i in 0..reader.len() {
        let mut file = reader.by_index(i).expect("zip entry");
        let name = file.name().to_string();
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).expect("read entry");
        if name == target_name {
            buf = transform(buf);
            replaced = true;
        }
        writer.start_file(&name, opts).expect("start file");
        writer.write_all(&buf).expect("write file");
    }
    assert!(replaced, "member {target_name} not found in archive");
    writer.finish().expect("finish zip").into_inner()
}

#[test]
fn f2_archived_f31_tab_after_t_refuses_and_t_removed_abstains() {
    let f31_bytes = include_bytes!("../fixtures/F31-tab-between.docx");
    assert_eq!(
        sha256_hex(f31_bytes),
        "eb7fb1a59660c6cae410a32a92706a8f639beedfdaa8380e6074ba1228b8a9be",
        "archived F31 bytes must match word-oracles commit f6bdbf7830ea7b0eaa342f45c94ef349976625f5"
    );

    let report = validate_bytes(f31_bytes);
    assert_eq!(report.verdict, Verdict::Fail, "archived F31 must fail: {report:?}");
    assert_eq!(report.findings.len(), 1, "archived F31 isolated finding: {:?}", report.findings);
    let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
    assert!(f.message.starts_with("coreprops/dcterms-modified/whitespace:"), "{:?}", f.message);
    assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");

    // Removing the T yields `2026-12-02\t15:04:05Z` (20 bytes), which is unprobed and must abstain.
    let t_removed = rewrite_zip_member(f31_bytes, "docProps/core.xml", |bytes| {
        let xml = String::from_utf8(bytes).expect("utf-8 core.xml");
        assert!(xml.contains("2026-12-02T\t15:04:05Z"), "expected archived F31 text with T retained");
        xml.replace("2026-12-02T\t15:04:05Z", "2026-12-02\t15:04:05Z").into_bytes()
    });
    let removed_report = validate_bytes(&t_removed);
    assert_eq!(removed_report.verdict, Verdict::Pass, "unprobed T-removed TAB must abstain: {removed_report:?}");
    assert!(!has(&removed_report, "COREPROP-TIMESTAMP"), "{:?}", removed_report.findings);
    assert!(removed_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{removed_report:?}");

    // Created carrier has not been probed with embedded TAB after T and must abstain.
    let created_tab_after_t = validate(&doc_with_core_xml(&core_xml_with_created("2026-12-02T\t15:04:05Z")));
    assert_eq!(created_tab_after_t.verdict, Verdict::Pass, "{created_tab_after_t:?}");
    assert!(!has(&created_tab_after_t, "COREPROP-TIMESTAMP"), "{:?}", created_tab_after_t.findings);
}

#[test]
fn f3_capture_loss_alone_abstains_with_incomplete_coverage() {
    // 256 UTF-8 bytes of U+00E9 (128 copies) and 256 ASCII 'x' are complete unprobed values -> Pass.
    for within_cap in ["\u{00E9}".repeat(128), "x".repeat(256)] {
        assert_eq!(within_cap.len(), 256);
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(&within_cap)));
        assert_eq!(report.verdict, Verdict::Pass, "len=256 unprobed: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");
    }

    // Crossing the 256-byte capture cap on anything outside measured G82 (300 digits) / G86
    // (canonical UTC + 260 digits) must abstain with Incomplete coverage, never an Observed Error.
    let unmeasured_lost = [
        ("128xU+00E9 + x (257B)", format!("{}x", "\u{00E9}".repeat(128))),
        ("130xU+00E9 (260B)", "\u{00E9}".repeat(130)),
        ("257x'x'", "x".repeat(257)),
        ("300 spaces", " ".repeat(300)),
        ("canonical + 300x'x'", format!("2026-12-02T15:04:05Z{}", "x".repeat(300))),
        ("257 digits", "1".repeat(257)),
        ("299 digits", "1".repeat(299)),
        ("301 digits", "1".repeat(301)),
        ("canonical + 259 digits", format!("2026-12-02T15:04:05Z{}", "1".repeat(259))),
        ("canonical + 261 digits", format!("2026-12-02T15:04:05Z{}", "1".repeat(261))),
        ("300B non-ASCII straddling cap", format!("{}\u{00E9}{}", "1".repeat(255), "1".repeat(43))),
        ("280B non-ASCII straddling cap", format!("2026-12-02T15:04:05Z{}\u{00E9}{}", "1".repeat(235), "1".repeat(23))),
    ];
    for (label, value) in unmeasured_lost {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(&value)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    }

    // Supported long measured shapes (G82: 300 digits; G86: canonical UTC + 260 digits) still fail
    // as Observed overlong with the check complete.
    for (label, value) in [
        ("G82 300 digits", "1".repeat(300)),
        ("G86 canonical + 260 digits", format!("2026-12-02T15:04:05Z{}", "1".repeat(260))),
        ("G86 leap canonical + 260 digits", format!("2024-02-29T00:00:00Z{}", "9".repeat(260))),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(&value)));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/overlong:"), "{label}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
    }
}

#[test]
fn f4_invalid_year_dependent_ordinal_and_iso_week_abstain() {
    for invalid_slot in
        ["2023-366", "2026-366", "1900-366", "2100-366", "2023-000", "2023-W53-7", "2024-W53-7", "2027-W53-1", "2000-W53-1", "2023-W00-1"]
    {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(invalid_slot)));
        assert_eq!(report.verdict, Verdict::Pass, "invalid slot {invalid_slot}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "invalid slot {invalid_slot}: {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "invalid slot {invalid_slot}");
    }

    for valid_slot in ["2024-366", "2000-366", "2023-365", "2026-W53-7", "2020-W53-7", "2004-W53-7", "2027-W01-1"] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(valid_slot)));
        assert_eq!(report.verdict, Verdict::Fail, "valid slot {valid_slot}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "valid slot {valid_slot}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/lexical:"), "valid slot {valid_slot}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "valid slot {valid_slot}");
    }
}

#[test]
fn f6_unresolved_entity_takes_precedence_over_structural_errors() {
    let make_doctype_core = |modified_inner: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "dcterms:W3CDTF">]>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            modified_inner
        )
    };

    for (label, inner) in [
        ("entity alone", "&t;".to_string()),
        ("entity + nested child", "&t;<dc:title/>".to_string()),
        ("nested child + entity", "<dc:title/>&t;".to_string()),
        ("entity + 257 digits", format!("&t;{}", "1".repeat(257))),
        ("entity + 300 digits", format!("&t;{}", "1".repeat(300))),
        ("300 digits + entity", format!("{}&t;", "1".repeat(300))),
    ] {
        let report = validate(&doc_with_core_xml(&make_doctype_core(&inner)));
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: must not emit structural COREPROP-TIMESTAMP: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: must withhold checks_run: {report:?}");
        assert!(has(&report, "XML-DOCTYPE"), "{label}: independent DOCTYPE finding must remain: {:?}", report.findings);
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
    }
}

#[test]
fn f7_unrecognized_target_mode_withholds_coreprop_timestamp_grade() {
    let f31 = include_bytes!("../../corpus/calibration/31-coreprop-modified-frac10-z.docx");

    let with_mode = |mode_attr: &str| {
        rewrite_zip_member(f31, "_rels/.rels", |bytes| {
            let xml = String::from_utf8(bytes).expect("utf-8 _rels/.rels");
            let needle = r#"Target="docProps/core.xml""#;
            assert!(xml.contains(needle), "expected core relationship in fixture 31 _rels/.rels: {xml}");
            xml.replace(needle, &format!(r#"{needle}{mode_attr}"#)).into_bytes()
        })
    };

    // Unrecognized or explicitly empty TargetMode must withhold COREPROP-TIMESTAMP with Incomplete.
    for (label, attr) in [
        ("TargetMode=Unknown", r#" TargetMode="Unknown""#),
        ("TargetMode=empty", r#" TargetMode="""#),
        ("TargetMode=lowercase internal", r#" TargetMode="internal""#),
    ] {
        let report = validate_bytes(&with_mode(attr));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("TargetMode")),
            "{label}: {:?}",
            report.coverage_notes
        );
    }

    // Explicit TargetMode="Internal" and omitted mode remain usable and grade Observed Error.
    for (label, attr) in [("omitted TargetMode", ""), ("TargetMode=Internal", r#" TargetMode="Internal""#)] {
        let report = validate_bytes(&with_mode(attr));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
    }

    // Explicit TargetMode="External" is not an internal core-properties target.
    let ext_report = validate_bytes(&with_mode(r#" TargetMode="External""#));
    assert_eq!(ext_report.verdict, Verdict::Pass, "TargetMode=External: {ext_report:?}");
    assert!(!has(&ext_report, "COREPROP-TIMESTAMP"), "{:?}", ext_report.findings);
    assert!(!ext_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{ext_report:?}");

    // Non-XML-typed target with TargetMode="Unknown" must not be XML-classified as core-properties.
    let mut opaque = Doc::minimal();
    opaque.add_with_override("docProps/core.bin", "application/octet-stream", b"not xml <<<".to_vec());
    let root_rels = rels_xml(&format!(
        concat!(
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.bin" TargetMode="Unknown"/>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    ));
    opaque.set("_rels/.rels", root_rels);
    let opaque_report = validate(&opaque);
    assert_eq!(opaque_report.verdict, Verdict::Incomplete, "{opaque_report:?}");
    assert!(!has(&opaque_report, "XML-MALFORMED"), "{:?}", opaque_report.findings);
    assert!(!has(&opaque_report, "COREPROP-TIMESTAMP"), "{:?}", opaque_report.findings);
    assert!(!opaque_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{opaque_report:?}");
}

#[test]
fn f9_overflow_notes_once_and_preserves_independent_coverage_loss() {
    let build_siblings = |count: usize, trailing: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"{}{}</cp:coreProperties>"#,
            ),
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF"/>"#.repeat(count),
            trailing,
        )
    };

    // 5,003 self-closing typed modified siblings -> 5,000 findings and exactly 1 overflow note.
    let r_5003 = validate(&doc_with_core_xml(&build_siblings(5_003, "")));
    assert_eq!(r_5003.verdict, Verdict::Fail);
    assert_eq!(r_5003.findings.iter().filter(|f| f.rule == "COREPROP-TIMESTAMP").count(), 5_000);
    assert_eq!(
        r_5003.coverage_notes.iter().filter(|n| n.contains("more than 5000 COREPROP-TIMESTAMP findings")).count(),
        1,
        "expected exactly one overflow note, got {:?}",
        r_5003.coverage_notes
    );
    assert!(!r_5003.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")));

    // 15,000 self-closing modified siblings followed by an unchecked 300-digit created value:
    // overflow note appears once, note budget is NOT exhausted, and the unchecked created explanation survives.
    let trailing_created = format!(r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#, "1".repeat(300));
    let r_15000 = validate(&doc_with_core_xml(&build_siblings(15_000, &trailing_created)));
    assert_eq!(r_15000.verdict, Verdict::Fail);
    assert_eq!(r_15000.findings.iter().filter(|f| f.rule == "COREPROP-TIMESTAMP").count(), 5_000);
    assert_eq!(
        r_15000.coverage_notes.iter().filter(|n| n.contains("more than 5000 COREPROP-TIMESTAMP findings")).count(),
        1,
        "expected exactly one overflow note, got {} notes",
        r_15000.coverage_notes.len()
    );
    assert_abstain_note("15000x modified + created oversized", &r_15000, "docProps/core.xml", "dcterms:created", "exceeds the capture budget");
    assert!(!r_15000.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")));
    assert!(!r_15000.checks_run.contains(&"COREPROP-TIMESTAMP"));
}

/// Extract one named member's raw bytes from a `.docx` ZIP archive.
fn read_zip_member(archive_bytes: &[u8], target_name: &str) -> Vec<u8> {
    let mut reader = zip::ZipArchive::new(Cursor::new(archive_bytes)).expect("valid zip");
    let mut file = reader.by_name(target_name).unwrap_or_else(|e| panic!("member {target_name}: {e}"));
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).expect("read entry");
    buf
}

/// Rewrite one named member and append extra members inside a raw `.docx` ZIP archive.
fn rewrite_zip_and_add_members(
    archive_bytes: &[u8],
    target_name: &str,
    mut transform: impl FnMut(Vec<u8>) -> Vec<u8>,
    extra: &[(&str, &[u8])],
) -> Vec<u8> {
    let mut reader = zip::ZipArchive::new(Cursor::new(archive_bytes)).expect("valid zip");
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut replaced = false;
    for i in 0..reader.len() {
        let mut file = reader.by_index(i).expect("zip entry");
        let name = file.name().to_string();
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).expect("read entry");
        if name == target_name {
            buf = transform(buf);
            replaced = true;
        }
        writer.start_file(&name, opts).expect("start file");
        writer.write_all(&buf).expect("write file");
    }
    assert!(replaced, "member {target_name} not found in archive");
    for &(name, bytes) in extra {
        writer.start_file(name, opts).expect("start extra file");
        writer.write_all(bytes).expect("write extra file");
    }
    writer.finish().expect("finish zip").into_inner()
}

#[test]
fn n1_f7_case_variant_external_target_mode_withholds_selection() {
    let f30 = include_bytes!("../../corpus/calibration/30-coreprop-timestamp-control.docx");
    let f31 = include_bytes!("../../corpus/calibration/31-coreprop-modified-frac10-z.docx");
    let clean_core = read_zip_member(f30, "docProps/core.xml");

    // Review N1 competing-target construction on calibration 31: keep 31's original internal core
    // edge, copy 30's clean core XML to docProps/other.xml, and append a second package core
    // relationship with fresh ID `extra` and the given TargetMode attribute.
    let with_competing_edge = |mode_attr: &str| {
        rewrite_zip_and_add_members(
            f31,
            "_rels/.rels",
            |bytes| {
                let xml = String::from_utf8(bytes).expect("utf-8 _rels/.rels");
                let extra_rel = format!(r#"<Relationship Id="extra" Type="{REL_CORE_PROPS}" Target="docProps/other.xml"{mode_attr}/>"#);
                assert!(xml.contains("</Relationships>"), "expected closing tag in _rels/.rels: {xml}");
                xml.replace("</Relationships>", &format!("{extra_rel}</Relationships>")).into_bytes()
            },
            &[("docProps/other.xml", &clean_core)],
        )
    };

    // Case variants of External and all other invalid spellings must leave selection unestablished
    // (Incomplete + unknown-selection coverage note, no COREPROP-TIMESTAMP finding, no checks_run).
    for (label, attr) in [
        ("competing TargetMode=external", r#" TargetMode="external""#),
        ("competing TargetMode=EXTERNAL", r#" TargetMode="EXTERNAL""#),
        ("competing TargetMode=eXtErNaL", r#" TargetMode="eXtErNaL""#),
        ("competing TargetMode=Unknown", r#" TargetMode="Unknown""#),
        ("competing TargetMode=empty", r#" TargetMode="""#),
        ("competing TargetMode=internal", r#" TargetMode="internal""#),
    ] {
        let report = validate_bytes(&with_competing_edge(attr));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("TargetMode")),
            "{label}: {:?}",
            report.coverage_notes
        );
    }

    // Control: exact `TargetMode="External"` (and entity-encoded `Ext&#101;rnal`) legitimately
    // leaves 31's internal core edge usable and retains the complete Observed `fraction` Fail.
    for (label, attr) in [
        ("competing exact TargetMode=External", r#" TargetMode="External""#),
        ("competing entity TargetMode=Ext&#101;rnal", r#" TargetMode="Ext&#101;rnal""#),
    ] {
        let report = validate_bytes(&with_competing_edge(attr));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/fraction:"), "{label}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
    }

    // Single-edge form on calibration 31: invalid case variants of External must withhold rather
    // than silently Pass without a coverage note.
    let with_sole_mode = |mode_attr: &str| {
        rewrite_zip_member(f31, "_rels/.rels", |bytes| {
            let xml = String::from_utf8(bytes).expect("utf-8 _rels/.rels");
            let needle = r#"Target="docProps/core.xml""#;
            assert!(xml.contains(needle), "expected core relationship in fixture 31 _rels/.rels: {xml}");
            xml.replace(needle, &format!(r#"{needle}{mode_attr}"#)).into_bytes()
        })
    };

    for (label, attr) in [
        ("sole TargetMode=external", r#" TargetMode="external""#),
        ("sole TargetMode=EXTERNAL", r#" TargetMode="EXTERNAL""#),
        ("sole TargetMode=Unknown", r#" TargetMode="Unknown""#),
        ("sole TargetMode=empty", r#" TargetMode="""#),
        ("sole TargetMode=internal", r#" TargetMode="internal""#),
    ] {
        let report = validate_bytes(&with_sole_mode(attr));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("TargetMode")),
            "{label}: {:?}",
            report.coverage_notes
        );
    }

    // Single-edge controls: exact `External` passes without running the rule; omitted mode, exact
    // `Internal`, and `Int&#101;rnal` retain the complete Fail on 31.
    let exact_ext = validate_bytes(&with_sole_mode(r#" TargetMode="External""#));
    assert_eq!(exact_ext.verdict, Verdict::Pass, "sole exact External: {exact_ext:?}");
    assert!(!has(&exact_ext, "COREPROP-TIMESTAMP"), "{:?}", exact_ext.findings);
    assert!(!exact_ext.checks_run.contains(&"COREPROP-TIMESTAMP"), "{exact_ext:?}");
    assert!(exact_ext.coverage_notes.is_empty(), "{:?}", exact_ext.coverage_notes);

    for (label, attr) in [
        ("sole omitted TargetMode", ""),
        ("sole TargetMode=Internal", r#" TargetMode="Internal""#),
        ("sole entity TargetMode=Int&#101;rnal", r#" TargetMode="Int&#101;rnal""#),
    ] {
        let report = validate_bytes(&with_sole_mode(attr));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/fraction:"), "{label}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
    }

    // Opaque non-XML-typed target with case-variant TargetMode="external" must not be XML-classified.
    let mut opaque = Doc::minimal();
    opaque.add_with_override("docProps/core.bin", "application/octet-stream", b"not xml <<<".to_vec());
    let root_rels = rels_xml(&format!(
        concat!(
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.bin" TargetMode="external"/>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    ));
    opaque.set("_rels/.rels", root_rels);
    let opaque_report = validate(&opaque);
    assert_eq!(opaque_report.verdict, Verdict::Incomplete, "{opaque_report:?}");
    assert!(!has(&opaque_report, "XML-MALFORMED"), "{:?}", opaque_report.findings);
    assert!(!has(&opaque_report, "COREPROP-TIMESTAMP"), "{:?}", opaque_report.findings);
    assert!(!opaque_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{opaque_report:?}");
}

#[test]
fn n2_f6_nested_unresolved_entity_defeats_timestamp_grading() {
    let make_doctype_core = |modified_inner: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "dcterms:W3CDTF">]>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            modified_inner
        )
    };

    // Unresolved general entity reference at any depth inside the active timestamp element must
    // suppress structural grading (nested-child, overlong, or any other), retain the unresolved
    // reference coverage note, withhold checks_run, and keep XML-DOCTYPE separate and unchanged.
    for (label, inner) in [
        ("depth-1 nested child entity", "<dc:title>&t;</dc:title>".to_string()),
        ("depth-2 nested child entity", "<dc:title><dc:subject>&t;</dc:subject></dc:title>".to_string()),
        ("depth-2 after empty sibling", "<dc:title><dc:subject/>&t;</dc:title>".to_string()),
        ("300 digits + depth-1 child entity", format!("{}<dc:title>&t;</dc:title>", "1".repeat(300))),
        ("depth-1 child entity + 300 digits", format!("<dc:title>&t;</dc:title>{}", "1".repeat(300))),
        // Fix1 F6 controls must stay withheld:
        ("entity alone", "&t;".to_string()),
        ("entity + nested child", "&t;<dc:title/>".to_string()),
        ("nested child + entity", "<dc:title/>&t;".to_string()),
        ("entity + 257 digits", format!("&t;{}", "1".repeat(257))),
        ("entity + 300 digits", format!("&t;{}", "1".repeat(300))),
        ("300 digits + entity", format!("{}&t;", "1".repeat(300))),
    ] {
        let report = validate(&doc_with_core_xml(&make_doctype_core(&inner)));
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: must not emit COREPROP-TIMESTAMP: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: must withhold checks_run: {report:?}");
        assert!(has(&report, "XML-DOCTYPE"), "{label}: independent DOCTYPE finding must remain: {:?}", report.findings);
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
    }

    // Controls: nested children with no unresolved reference (empty child, resolved numeric char
    // ref `&#50;`, or resolved predefined XML entity `&lt;`) must retain the Observed nested-child
    // refusal alongside XML-DOCTYPE and NOT emit an unresolved-entity note.
    for (label, inner) in [
        ("empty nested child", "<dc:title/>"),
        ("nested child with numeric char ref", "<dc:title>&#50;</dc:title>"),
        ("nested child with predefined entity", "<dc:title>&lt;</dc:title>"),
    ] {
        let report = validate(&doc_with_core_xml(&make_doctype_core(inner)));
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/nested-child:"), "{label}: {:?}", f.message);
        assert!(has(&report, "XML-DOCTYPE"), "{label}: independent DOCTYPE finding must remain: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: DOCTYPE subset still withholds checks_run");
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("unresolved entity")),
            "{label}: resolved reference must not report unresolved entity: {:?}",
            report.coverage_notes
        );
    }
}

fn doc_with_core_xml_at(part: &str, core_xml: &str) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override(part, CT_CORE_PROPS, core_xml);
    let root_rels = rels_xml(&format!(
        concat!(
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{}" Target="{}"/>"#,
        ),
        REL_CORE_PROPS, part,
    ));
    d.set("_rels/.rels", root_rels);
    d
}

fn assert_foreign_core_root_withheld(label: &str, part: &str, report: &Report) {
    assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
    assert!(!has(report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
    assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
    assert!(
        report.coverage_notes.iter().any(|n| n.contains(part) && n.contains("COREPROP-TIMESTAMP") && n.contains("coreProperties")),
        "{label}: expected coverage note naming {part}, coreProperties, and COREPROP-TIMESTAMP, got {:?}",
        report.coverage_notes
    );
}

#[test]
fn finding3_start_form_foreign_root_withholds_check() {
    let cases = [
        (
            "start foreign root with bad timestamp",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<x:root xmlns:x="urn:foreign" xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T25:04:05Z</dcterms:modified>"#,
                r#"</x:root>"#,
            ),
        ),
        (
            "start foreign root without timestamps",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><x:root xmlns:x="urn:foreign"></x:root>"#,
        ),
        ("start unprefixed foreign root", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><root></root>"#),
        (
            "start core-properties namespace with wrong local name",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:other xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"></cp:other>"#,
            ),
        ),
        (
            "start mc:AlternateContent foreign root",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">"#,
                r#"<mc:Choice Requires="w14"/><mc:Fallback/>"#,
                r#"</mc:AlternateContent>"#,
            ),
        ),
    ];
    for (label, xml) in cases {
        let report = validate(&doc_with_core_xml(xml));
        assert_foreign_core_root_withheld(label, "docProps/core.xml", &report);
    }

    let custom_part = "custom/meta.xml";
    let custom_report = validate(&doc_with_core_xml_at(custom_part, cases[0].1));
    assert_foreign_core_root_withheld("start foreign root at custom target path", custom_part, &custom_report);
}

#[test]
fn finding3_empty_form_foreign_root_withholds_check() {
    let cases = [
        ("empty prefixed foreign root", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><x:root xmlns:x="urn:foreign"/>"#),
        ("empty unprefixed foreign root", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><root/>"#),
        (
            "empty core-properties namespace with wrong local name",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:other xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#,
            ),
        ),
        (
            "empty mc:AlternateContent foreign root",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"/>"#,
        ),
    ];
    for (label, xml) in cases {
        let report = validate(&doc_with_core_xml(xml));
        assert_foreign_core_root_withheld(label, "docProps/core.xml", &report);
    }
}

#[test]
fn finding3_core_properties_local_name_in_foreign_namespace_withholds_check() {
    let cases = [
        (
            "start coreProperties in foreign namespace with bad timestamp",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<x:coreProperties xmlns:x="urn:foreign" xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T25:04:05Z</dcterms:modified>"#,
                r#"</x:coreProperties>"#,
            ),
        ),
        (
            "empty coreProperties in foreign namespace",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><x:coreProperties xmlns:x="urn:foreign"/>"#,
        ),
        (
            "start coreProperties with foreign default namespace",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><coreProperties xmlns="urn:foreign"></coreProperties>"#,
        ),
        (
            "empty coreProperties with foreign default namespace",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><coreProperties xmlns="urn:foreign"/>"#,
        ),
        ("start unnamespaced coreProperties", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><coreProperties></coreProperties>"#),
        ("empty unnamespaced coreProperties", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><coreProperties/>"#),
    ];
    for (label, xml) in cases {
        let report = validate(&doc_with_core_xml(xml));
        assert_foreign_core_root_withheld(label, "docProps/core.xml", &report);
    }
}

#[test]
fn finding3_cp_prefix_bound_to_foreign_uri_withholds_check() {
    let cases = [
        (
            "start cp:coreProperties bound to urn:foreign with bad timestamp",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="urn:foreign" xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T25:04:05Z</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
        ),
        (
            "empty cp:coreProperties bound to urn:foreign",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="urn:foreign"/>"#,
        ),
        (
            "empty cp:coreProperties bound to custom-properties URI",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties"/>"#,
            ),
        ),
        (
            "empty cp:coreProperties bound to case-mismatched core-properties URI",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/Core-Properties"/>"#,
            ),
        ),
    ];
    for (label, xml) in cases {
        let report = validate(&doc_with_core_xml(xml));
        assert_foreign_core_root_withheld(label, "docProps/core.xml", &report);
    }
}

#[test]
fn finding3_genuine_core_properties_root_empty_and_no_timestamps_preserve_pass() {
    let cases = [
        (
            "self-closing cp:coreProperties",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#,
            ),
        ),
        (
            "self-closing custom prefix coreProperties",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<p:coreProperties xmlns:p="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#,
            ),
        ),
        (
            "self-closing default-namespace coreProperties",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<coreProperties xmlns="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#,
            ),
        ),
        (
            "paired empty cp:coreProperties",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"></cp:coreProperties>"#,
            ),
        ),
        (
            "genuine cp:coreProperties with non-timestamp children only",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/">"#,
                r#"<dc:title>Test</dc:title><dc:creator>Author</dc:creator>"#,
                r#"</cp:coreProperties>"#,
            ),
        ),
        (
            "genuine default-namespace coreProperties with non-timestamp child",
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<coreProperties xmlns="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/">"#,
                r#"<dc:title>Test</dc:title>"#,
                r#"</coreProperties>"#,
            ),
        ),
    ];
    for (label, xml) in cases {
        let report = validate(&doc_with_core_xml(xml));
        assert_eq!(report.verdict, Verdict::Pass, "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label}: {:?}", report.findings);
        assert!(report.coverage_notes.is_empty(), "{label}: {:?}", report.coverage_notes);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
    }

    // Genuine cp:coreProperties containing a nested mc:AlternateContent must NOT be mistaken for
    // a foreign root (AuxOpen::Skip only indicates a foreign root at the document element).
    let nested_alt = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">"#,
        r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback/></mc:AlternateContent>"#,
        r#"</cp:coreProperties>"#,
    );
    let alt_report = validate(&doc_with_core_xml(nested_alt));
    assert_eq!(alt_report.verdict, Verdict::Pass, "nested mc:AlternateContent under genuine root: {alt_report:?}");
    assert!(alt_report.findings.is_empty(), "{:?}", alt_report.findings);
    assert!(alt_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{alt_report:?}");
    assert!(
        !alt_report.coverage_notes.iter().any(|n| n.contains("coreProperties") && n.contains("COREPROP-TIMESTAMP")),
        "nested mc:AlternateContent must not emit foreign-root note: {:?}",
        alt_report.coverage_notes
    );
}

fn core_xml_with_elements(doctype: Option<&str>, body: &str) -> String {
    let dt = doctype.unwrap_or("");
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            "{dt}",
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
            r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
            r#"xmlns:probe="urn:wordcraft:probe">"#,
            r#"<dc:title>Test</dc:title>"#,
            "{body}",
            r#"</cp:coreProperties>"#,
        ),
        dt = dt,
        body = body,
    )
}

/// Matches a `COREPROP-TIMESTAMP` abstention coverage note emitted by `CoreTimestampAbstains::emit`
/// (single-bucket, compacted multi-bucket summary, or exhaustion-marker folded form) where `elem`
/// is bound to its own `detail` as one complete clause for `part`.
fn note_has_abstain_clause(note: &str, part: &str, count: usize, elem: &str, detail: &str) -> bool {
    const EXHAUSTED_PREFIX: &str = "coverage-note budget exhausted; additional explanations omitted; ";
    const SINGULAR_SUFFIX: &str = "; that value was not checked for COREPROP-TIMESTAMP";
    const PLURAL_SUFFIX: &str = "; those values were not checked for COREPROP-TIMESTAMP";

    if count == 0 {
        return false;
    }
    let body = note.strip_prefix(EXHAUSTED_PREFIX).unwrap_or(note);
    let Some(rest) = body.strip_prefix(part).and_then(|s| s.strip_prefix(" contains ")) else {
        return false;
    };
    let (clauses_str, plural_suffix) = if let Some(s) = rest.strip_suffix(SINGULAR_SUFFIX) {
        (s, false)
    } else if let Some(s) = rest.strip_suffix(PLURAL_SUFFIX) {
        (s, true)
    } else {
        return false;
    };

    let expected_clause = if count == 1 { format!("a {elem} value that {detail}") } else { format!("{count} {elem} values where each {detail}") };

    if let Some((head, last)) = clauses_str.split_once(", and ") {
        if !plural_suffix
            || !head.contains(", ")
            || head.contains(" and ")
            || last.is_empty()
            || last.contains(", ")
            || last.contains(" and ")
            || head.split(", ").any(str::is_empty)
        {
            return false;
        }
        head.split(", ").any(|c| c == expected_clause) || last == expected_clause
    } else if let Some((first, second)) = clauses_str.split_once(" and ") {
        if !plural_suffix || first.is_empty() || second.is_empty() || first.contains(", ") || second.contains(", ") || second.contains(" and ") {
            return false;
        }
        first == expected_clause || second == expected_clause
    } else {
        if clauses_str.contains(", ") || plural_suffix != (count > 1) {
            return false;
        }
        clauses_str == expected_clause
    }
}

fn assert_abstain_note_count(label: &str, report: &Report, part: &str, count: usize, elem: &str, detail: &str) {
    let expected_clause = if count == 1 { format!("a {elem} value that {detail}") } else { format!("{count} {elem} values where each {detail}") };
    if !report.coverage_notes.iter().any(|n| note_has_abstain_clause(n, part, count, elem, detail)) {
        let shown: Vec<&String> = if report.coverage_notes.len() <= 20 {
            report.coverage_notes.iter().collect()
        } else {
            report.coverage_notes.iter().filter(|n| n.contains("COREPROP-TIMESTAMP") || n.contains(part)).collect()
        };
        panic!(
            "{label}: expected abstention coverage note for {part} containing clause {expected_clause:?}, got {} note(s) (relevant: {shown:?})",
            report.coverage_notes.len()
        );
    }
}

fn assert_abstain_note(label: &str, report: &Report, part: &str, elem: &str, detail: &str) {
    assert_abstain_note_count(label, report, part, 1, elem, detail);
}

#[test]
fn coreprop_timestamp_single_abstain_controls_remain_named() {
    const DOCTYPE_ENTITY: &str = r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "2026-12-02T15:04:05Z">]>"#;
    let elem_a = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:created>"#;
    let elem_b = format!(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#, "x".repeat(257));
    let elem_c = format!(r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#, "\u{00E9}".repeat(130));
    let elem_d = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">&t;</dcterms:modified>"#;
    let clean_created = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#;
    let clean_modified = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#;

    for (label, body, elem, detail) in [
        ("A only (created nested child)", format!("{elem_a}{clean_modified}"), "dcterms:created", "contains a nested child element"),
        ("B only (modified ASCII capture loss)", format!("{clean_created}{elem_b}"), "dcterms:modified", "exceeds the capture budget"),
        ("C only (created non-ASCII capture loss)", format!("{elem_c}{clean_modified}"), "dcterms:created", "exceeds the capture budget"),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_elements(None, &body)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert_eq!(report.coverage_notes.len(), 1, "{label}: {:?}", report.coverage_notes);
        assert_abstain_note(label, &report, "docProps/core.xml", elem, detail);
    }

    // D alone (with DOCTYPE): XML-DOCTYPE Error remains unchanged and D + DOCTYPE notes both appear.
    let rep_d = validate(&doc_with_core_xml(&core_xml_with_elements(Some(DOCTYPE_ENTITY), &format!("{clean_created}{elem_d}"))));
    assert_eq!(rep_d.verdict, Verdict::Fail, "D only: {rep_d:?}");
    assert_eq!(rep_d.findings.len(), 1, "D only: {:?}", rep_d.findings);
    assert!(has(&rep_d, "XML-DOCTYPE"), "D only: {:?}", rep_d.findings);
    assert!(!has(&rep_d, "COREPROP-TIMESTAMP"), "D only: {:?}", rep_d.findings);
    assert!(!rep_d.checks_run.contains(&"COREPROP-TIMESTAMP"), "D only: {rep_d:?}");
    assert_abstain_note("D only", &rep_d, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
    assert!(
        rep_d.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")),
        "D only: {:?}",
        rep_d.coverage_notes
    );

    // Negative controls: measured-open timestamps pass cleanly with no coverage notes, whereas an
    // ordinary unprobed value passes with an informational unprobed note (and no structural abstain).
    let open_rep = validate(&doc_with_core_xml(&core_xml_with_elements(None, &format!("{clean_created}{clean_modified}"))));
    assert_eq!(open_rep.verdict, Verdict::Pass, "measured open control: {open_rep:?}");
    assert!(open_rep.findings.is_empty(), "{:?}", open_rep.findings);
    assert!(open_rep.coverage_notes.is_empty(), "{:?}", open_rep.coverage_notes);
    assert!(open_rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{open_rep:?}");

    let neg_body = format!(r#"{clean_created}<dcterms:modified xsi:type="dcterms:W3CDTF">not-a-timestamp</dcterms:modified>"#);
    let rep_neg = validate(&doc_with_core_xml(&core_xml_with_elements(None, &neg_body)));
    assert_eq!(rep_neg.verdict, Verdict::Pass, "ordinary unmeasured control: {rep_neg:?}");
    assert!(rep_neg.findings.is_empty(), "{:?}", rep_neg.findings);
    assert_eq!(
        rep_neg.coverage_notes,
        vec![
            "docProps/core.xml contains a dcterms:modified value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for that value"
                .to_string()
        ],
        "{:?}",
        rep_neg.coverage_notes
    );
    assert!(rep_neg.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_neg:?}");
}

#[test]
fn coreprop_timestamp_two_abstains_name_every_value_in_both_orders() {
    let elem_a = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:created>"#;
    let elem_b = format!(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#, "x".repeat(257));

    for (label, body) in [
        ("A then B (nested child then capture budget)", format!("{elem_a}{elem_b}")),
        ("B then A (capture budget then nested child)", format!("{elem_b}{elem_a}")),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_elements(None, &body)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:created", "contains a nested child element");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    }

    // Custom core-properties part path is named on every abstaining value's note.
    let custom_part = "custom/meta.xml";
    let custom_report = validate(&doc_with_core_xml_at(custom_part, &core_xml_with_elements(None, &format!("{elem_a}{elem_b}"))));
    assert_eq!(custom_report.verdict, Verdict::Incomplete, "custom part A+B: {custom_report:?}");
    assert!(custom_report.findings.is_empty(), "{:?}", custom_report.findings);
    assert!(!custom_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{custom_report:?}");
    assert_abstain_note("custom part A+B", &custom_report, custom_part, "dcterms:created", "contains a nested child element");
    assert_abstain_note("custom part A+B", &custom_report, custom_part, "dcterms:modified", "exceeds the capture budget");
}

#[test]
fn coreprop_timestamp_three_abstains_name_every_value_in_both_orders() {
    const DOCTYPE_ENTITY: &str = r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "2026-12-02T15:04:05Z">]>"#;
    let elem_a = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:created>"#;
    let elem_b = format!(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#, "x".repeat(257));
    let elem_c = format!(r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#, "\u{00E9}".repeat(130));
    let elem_d = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">&t;</dcterms:modified>"#;

    // Three DOCTYPE-free abstaining values (A, B, C) in forward and reverse document orders.
    for (label, body) in [("A, B, C forward", format!("{elem_a}{elem_b}{elem_c}")), ("C, B, A reversed", format!("{elem_c}{elem_b}{elem_a}"))] {
        let report = validate(&doc_with_core_xml(&core_xml_with_elements(None, &body)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:created", "contains a nested child element");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:created", "exceeds the capture budget");
    }

    // Three distinct detail strings (A, B, D) with DOCTYPE in forward, D-first, and reversed orders.
    for (label, body) in [
        ("A, B, D forward (with DOCTYPE)", format!("{elem_a}{elem_b}{elem_d}")),
        ("D, A, B D-first (with DOCTYPE)", format!("{elem_d}{elem_a}{elem_b}")),
        ("D, B, A reversed (with DOCTYPE)", format!("{elem_d}{elem_b}{elem_a}")),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_elements(Some(DOCTYPE_ENTITY), &body)));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{label}: {:?}", report.findings);
        assert!(has(&report, "XML-DOCTYPE"), "{label}: {:?}", report.findings);
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:created", "contains a nested child element");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")),
            "{label}: expected DOCTYPE coverage note, got {:?}",
            report.coverage_notes
        );
    }
}

#[test]
fn coreprop_timestamp_repeated_abstains_account_for_all_without_exhausting_notes() {
    let elem_a = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:created>"#;
    let elem_b = format!(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#, "x".repeat(257));

    // Two identical-shape abstains explicitly account for both values rather than reporting a single value.
    let dup_report = validate(&doc_with_core_xml(&core_xml_with_elements(None, &format!("{elem_a}{elem_a}"))));
    assert_eq!(dup_report.verdict, Verdict::Incomplete, "2x A: {dup_report:?}");
    assert!(dup_report.findings.is_empty(), "{:?}", dup_report.findings);
    assert!(!dup_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{dup_report:?}");
    assert_abstain_note_count("2x A", &dup_report, "docProps/core.xml", 2, "dcterms:created", "contains a nested child element");

    // 15,000 repeated abstaining elements followed by a second abstain shape must not exhaust the
    // 10,000-note budget and must still name the trailing distinct abstain.
    let flood_body = format!("{}{elem_b}", elem_a.repeat(15_000));
    let flood_report = validate(&doc_with_core_xml(&core_xml_with_elements(None, &flood_body)));
    assert_eq!(flood_report.verdict, Verdict::Incomplete, "15000x A + B: {flood_report:?}");
    assert!(flood_report.findings.is_empty(), "{:?}", flood_report.findings);
    assert!(!flood_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{flood_report:?}");
    assert_abstain_note_count("15000x A + B", &flood_report, "docProps/core.xml", 15_000, "dcterms:created", "contains a nested child element");
    assert_abstain_note("15000x A + B", &flood_report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    assert!(
        !flood_report.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")),
        "repeated abstains must not exhaust coverage-note budget: {:?}",
        flood_report.coverage_notes
    );

    // Combined measured refusal + multiple abstains keeps the Fail verdict/finding unchanged while
    // naming every abstaining value.
    let refusal = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#;
    let mixed = validate(&doc_with_core_xml(&core_xml_with_elements(None, &format!("{refusal}{elem_a}{elem_b}"))));
    assert_eq!(mixed.verdict, Verdict::Fail, "refusal + A + B: {mixed:?}");
    assert_eq!(mixed.findings.len(), 1, "{:?}", mixed.findings);
    let f = assert_finding(&mixed, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
    assert!(f.message.starts_with("coreprops/dcterms-modified/lexical:"), "{:?}", f.message);
    assert!(!mixed.checks_run.contains(&"COREPROP-TIMESTAMP"), "{mixed:?}");
    assert_abstain_note("refusal + A + B", &mixed, "docProps/core.xml", "dcterms:created", "contains a nested child element");
    assert_abstain_note("refusal + A + B", &mixed, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
}

fn build_stored_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, bytes) in entries {
        w.start_file(name, opts).expect("start zip entry");
        w.write_all(bytes).expect("write zip entry");
    }
    w.finish().expect("finish zip").into_inner()
}

fn build_early_encoding_zip(early_count: usize, core_xml: &str, doc_body: &str) -> Vec<u8> {
    let mut doc = doc_with_core_xml(core_xml);
    doc.set_document(doc_body);
    let mut entries = doc.entries;
    entries.reserve(early_count);
    let body = br#"<?xml version="1.0" encoding="X-UNKNOWN"?><x/>"#.to_vec();
    for i in 0..early_count {
        entries.push((format!("extra/{i:05}.xml"), body.clone()));
    }
    build_stored_zip(&entries)
}

#[test]
fn coreprop_timestamp_bucket_notes_do_not_hide_finding_limit_disclosure() {
    let elem_a = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:created>"#;
    let elem_b = format!(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#, "x".repeat(257));
    let core_xml = core_xml_with_elements(None, &format!("{elem_a}{elem_b}"));

    let mut comments = String::with_capacity(9_998 * 42 + 128);
    comments.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
    );
    for id in 1..=9_998 {
        let _ = write!(comments, r#"<w:comment w:id="{id}"><w:p/></w:comment>"#);
    }
    comments.push_str("</w:comments>");

    let build = |docpr_pairs: usize| -> Vec<u8> {
        let mut doc = doc_with_core_xml(&core_xml);
        doc.add_linked("word/comments.xml", CT_COMMENTS, comments.as_bytes().to_vec());
        let mut body = String::with_capacity(docpr_pairs * 72 + 64);
        body.push_str("<w:p><w:r>");
        for id in 1..=docpr_pairs {
            let _ = write!(body, r#"<wp:docPr id="{id}" name="Art"/><wp:docPr id="{id}" name="Art"/>"#);
        }
        body.push_str("</w:r></w:p>");
        doc.set_document(&body);
        build_stored_zip(&doc.entries)
    };

    // At the exact finding limit (N = 5,000), 2 bucket notes + 9,998 comment notes fit in the
    // 10,000-note budget unchanged (preserving per-bucket notes byte-for-byte below overflow).
    let r_5000 = validate_bytes(&build(5_000));
    assert_eq!(r_5000.verdict, Verdict::Incomplete, "N=5000: {r_5000:?}");
    assert_eq!(r_5000.findings.iter().filter(|f| f.rule == "ID-DOCPR-DUP").count(), 5_000);
    assert!(!r_5000.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(r_5000.coverage_notes.len(), 10_000);
    assert_eq!(
        r_5000.coverage_notes[0],
        "docProps/core.xml contains a dcterms:created value that contains a nested child element; that value was not checked for COREPROP-TIMESTAMP"
    );
    assert_eq!(
        r_5000.coverage_notes[1],
        "docProps/core.xml contains a dcterms:modified value that exceeds the capture budget; that value was not checked for COREPROP-TIMESTAMP"
    );
    assert!(!r_5000.coverage_notes.iter().any(|n| n.contains("more than 5000 ID-DOCPR-DUP findings")));
    assert!(!r_5000.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")));

    // One over the finding limit (N = 5,001) and beyond (N = 5,002): the extra bucket note must
    // not silently displace ID-DOCPR-DUP's finding-limit disclosure; both abstaining buckets and
    // the omitted-findings disclosure must survive.
    for n in [5_001, 5_002] {
        let report = validate_bytes(&build(n));
        assert_eq!(report.verdict, Verdict::Incomplete, "N={n}: {report:?}");
        assert_eq!(report.findings.iter().filter(|f| f.rule == "ID-DOCPR-DUP").count(), 5_000, "N={n}");
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "N={n}");
        assert!(report.coverage_notes.len() <= 10_000, "N={n}: {}", report.coverage_notes.len());
        assert!(
            report.coverage_notes != r_5000.coverage_notes,
            "N={n} must not be silently identical to N=5000; tail={:?}",
            report.coverage_notes.last()
        );
        assert!(
            report.coverage_notes.iter().any(|note| note == "more than 5000 ID-DOCPR-DUP findings were found; further ones were not recorded"),
            "N={n}: omitted-findings disclosure must survive alongside bucket notes; tail={:?}",
            report.coverage_notes.last()
        );
        assert_abstain_note(&format!("N={n} A"), &report, "docProps/core.xml", "dcterms:created", "contains a nested child element");
        assert_abstain_note(&format!("N={n} B"), &report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    }
}

#[test]
fn coreprop_timestamp_bucket_notes_do_not_displace_later_notes_at_budget() {
    const DOCTYPE_ENTITY: &str = r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "2026-12-02T15:04:05Z">]>"#;
    let elem_a = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:created>"#;
    let elem_b = format!(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#, "x".repeat(257));
    let elem_d = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">&t;</dcterms:modified>"#;
    let core_xml = core_xml_with_elements(Some(DOCTYPE_ENTITY), &format!("{elem_a}{elem_b}{elem_d}"));

    // 9,996 early unsupported-encoding notes + A+B+D + DOCTYPE subset note + missing-styles note:
    // compacting the 3 abstain buckets preserves all 3 abstain names, DOCTYPE, and missing-styles.
    let style_body = r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Hi</w:t></w:r></w:p>"#;
    let r_9996 = validate_bytes(&build_early_encoding_zip(9_996, &core_xml, style_body));
    assert_eq!(r_9996.verdict, Verdict::Fail);
    assert!(has(&r_9996, "XML-DOCTYPE"));
    assert!(!r_9996.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert!(r_9996.coverage_notes.len() <= 10_000);
    assert_abstain_note("9996 A", &r_9996, "docProps/core.xml", "dcterms:created", "contains a nested child element");
    assert_abstain_note("9996 B", &r_9996, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    assert_abstain_note("9996 D", &r_9996, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
    assert!(
        r_9996.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")),
        "9996: expected DOCTYPE subset note to survive, tail={:?}",
        &r_9996.coverage_notes[r_9996.coverage_notes.len().saturating_sub(5)..]
    );
    assert!(
        r_9996.coverage_notes.iter().any(|n| n.contains("no styles part is reachable")),
        "9996: expected missing-styles note to survive, tail={:?}",
        &r_9996.coverage_notes[r_9996.coverage_notes.len().saturating_sub(5)..]
    );
    assert!(!r_9996.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")));

    // 9,997 early notes + A+B+D + DOCTYPE (no style ref): D and DOCTYPE must both survive.
    let plain_body = r#"<w:p><w:r><w:t>Hi</w:t></w:r></w:p>"#;
    let r_9997 = validate_bytes(&build_early_encoding_zip(9_997, &core_xml, plain_body));
    assert_eq!(r_9997.verdict, Verdict::Fail);
    assert!(has(&r_9997, "XML-DOCTYPE"));
    assert!(!r_9997.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert!(r_9997.coverage_notes.len() <= 10_000);
    assert_abstain_note("9997 A", &r_9997, "docProps/core.xml", "dcterms:created", "contains a nested child element");
    assert_abstain_note("9997 B", &r_9997, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    assert_abstain_note("9997 D", &r_9997, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
    assert!(
        r_9997.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")),
        "9997: expected DOCTYPE subset note to survive, tail={:?}",
        &r_9997.coverage_notes[r_9997.coverage_notes.len().saturating_sub(5)..]
    );
    assert!(!r_9997.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")));
}

#[test]
fn coreprop_timestamp_abstain_survives_finding_cap_and_note_budget_pressure() {
    let elem_a = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:created>"#;
    let elem_b = format!(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#, "x".repeat(257));
    let garbage_flood = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#.repeat(5_001);
    let plain_body = r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#;
    let style_body = r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Hello</w:t></w:r></w:p>"#;

    let a_first_core = core_xml_with_elements(None, &format!("{elem_a}{garbage_flood}"));
    let a_last_core = core_xml_with_elements(None, &format!("{garbage_flood}{elem_a}"));

    // Below the note budget, both orders around the finding cap keep exact note wording and order
    // matching base head 539672c2c (overflow notice then abstain note).
    for (label, core_xml) in [("below-budget A before flood", &a_first_core), ("below-budget A after flood", &a_last_core)] {
        let report = validate(&doc_with_core_xml(core_xml));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        assert_eq!(report.findings.iter().filter(|f| f.rule == "COREPROP-TIMESTAMP").count(), 5_000, "{label}");
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
        assert_eq!(
            report.coverage_notes,
            vec![
                "more than 5000 COREPROP-TIMESTAMP findings were found; further ones were not recorded".to_string(),
                "docProps/core.xml contains a dcterms:created value that contains a nested child element; that value was not checked for COREPROP-TIMESTAMP"
                    .to_string(),
            ],
            "{label}"
        );
    }

    // Last-slot construction: 9,999 early unsupported-encoding notes leave 1 slot before
    // core-properties grading; in both A-first and A-last orders, truncation is disclosed AND
    // the sole abstaining value stays named instead of disappearing behind a generic marker.
    for (label, core_xml) in [("last-slot A before flood", &a_first_core), ("last-slot A after flood", &a_last_core)] {
        let report = validate_bytes(&build_early_encoding_zip(9_999, core_xml, plain_body));
        assert_eq!(report.verdict, Verdict::Fail, "{label}");
        assert_eq!(report.findings.iter().filter(|f| f.rule == "COREPROP-TIMESTAMP").count(), 5_000, "{label}");
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
        assert_eq!(report.coverage_notes.len(), 10_000, "{label}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")),
            "{label}: expected truncation disclosure, last={:?}",
            report.coverage_notes.last()
        );
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:created", "contains a nested child element");
    }

    // Pre-exhausted note budget (10,001 early notes) + A+B + trailing missing-styles note after
    // core properties: exhaustion marker discloses omission AND preserves both A and B names even
    // after later notes attempt to write past the full budget.
    let ab_core = core_xml_with_elements(None, &format!("{elem_a}{elem_b}"));
    let exhausted = validate_bytes(&build_early_encoding_zip(10_001, &ab_core, style_body));
    assert_eq!(exhausted.verdict, Verdict::Incomplete);
    assert!(exhausted.findings.is_empty());
    assert!(!exhausted.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(exhausted.coverage_notes.len(), 10_000);
    assert!(
        exhausted.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")),
        "pre-exhausted: expected truncation disclosure, last={:?}",
        exhausted.coverage_notes.last()
    );
    assert_abstain_note("pre-exhausted A", &exhausted, "docProps/core.xml", "dcterms:created", "contains a nested child element");
    assert_abstain_note("pre-exhausted B", &exhausted, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
}

#[test]
fn coreprop_timestamp_abstain_note_matcher_binds_element_to_own_reason() {
    const PART: &str = "docProps/core.xml";
    const NESTED: &str = "contains a nested child element";
    const CAPTURE: &str = "exceeds the capture budget";
    const ENTITY: &str = "contains an unresolved entity reference";

    // Correctly paired 2-bucket combined summary (2a) accepts true pairs and rejects swapped pairs.
    let combined_ab = "docProps/core.xml contains a dcterms:created value that contains a nested child element and a dcterms:modified value that exceeds the capture budget; those values were not checked for COREPROP-TIMESTAMP";
    assert!(note_has_abstain_clause(combined_ab, PART, 1, "dcterms:created", NESTED));
    assert!(note_has_abstain_clause(combined_ab, PART, 1, "dcterms:modified", CAPTURE));
    assert!(!note_has_abstain_clause(combined_ab, PART, 1, "dcterms:created", CAPTURE));
    assert!(!note_has_abstain_clause(combined_ab, PART, 1, "dcterms:modified", NESTED));

    // Swapped 2-bucket combined summary (2b) rejects the expected element-reason pairs.
    let swapped_ab = "docProps/core.xml contains a dcterms:created value that exceeds the capture budget and a dcterms:modified value that contains a nested child element; those values were not checked for COREPROP-TIMESTAMP";
    assert!(!note_has_abstain_clause(swapped_ab, PART, 1, "dcterms:created", NESTED));
    assert!(!note_has_abstain_clause(swapped_ab, PART, 1, "dcterms:modified", CAPTURE));

    // Swapped exhaustion-marker folded note (2c) rejects the expected element-reason pairs.
    let swapped_folded_ab = format!("coverage-note budget exhausted; additional explanations omitted; {swapped_ab}");
    assert!(!note_has_abstain_clause(&swapped_folded_ab, PART, 1, "dcterms:created", NESTED));
    assert!(!note_has_abstain_clause(&swapped_folded_ab, PART, 1, "dcterms:modified", CAPTURE));

    // Swapped 3-bucket combined note (2d) rejects all three expected element-reason pairs.
    let swapped_abd = "docProps/core.xml contains a dcterms:created value that contains an unresolved entity reference, a dcterms:modified value that contains a nested child element, and a dcterms:created value that exceeds the capture budget; those values were not checked for COREPROP-TIMESTAMP";
    assert!(!note_has_abstain_clause(swapped_abd, PART, 1, "dcterms:created", NESTED));
    assert!(!note_has_abstain_clause(swapped_abd, PART, 1, "dcterms:modified", CAPTURE));
    assert!(!note_has_abstain_clause(swapped_abd, PART, 1, "dcterms:modified", ENTITY));

    // Separate per-bucket notes (2e) match only their own pair and enforce singular suffix.
    let sep_a =
        "docProps/core.xml contains a dcterms:created value that contains a nested child element; that value was not checked for COREPROP-TIMESTAMP";
    let sep_b =
        "docProps/core.xml contains a dcterms:modified value that exceeds the capture budget; that value was not checked for COREPROP-TIMESTAMP";
    assert!(note_has_abstain_clause(sep_a, PART, 1, "dcterms:created", NESTED));
    assert!(!note_has_abstain_clause(sep_a, PART, 1, "dcterms:modified", CAPTURE));
    assert!(note_has_abstain_clause(sep_b, PART, 1, "dcterms:modified", CAPTURE));
    assert!(!note_has_abstain_clause(sep_b, PART, 1, "dcterms:created", NESTED));

    // Counted-bucket clause binding rejects swapped reasons and prefix-substring counts (2 vs 12).
    let combined_counted = "docProps/core.xml contains 2 dcterms:created values where each contains a nested child element and 12 dcterms:modified values where each exceeds the capture budget; those values were not checked for COREPROP-TIMESTAMP";
    assert!(note_has_abstain_clause(combined_counted, PART, 2, "dcterms:created", NESTED));
    assert!(note_has_abstain_clause(combined_counted, PART, 12, "dcterms:modified", CAPTURE));
    assert!(!note_has_abstain_clause(combined_counted, PART, 2, "dcterms:modified", CAPTURE));
    assert!(!note_has_abstain_clause(combined_counted, PART, 2, "dcterms:created", CAPTURE));
    assert!(!note_has_abstain_clause(combined_counted, PART, 12, "dcterms:modified", NESTED));

    // End-to-end folded C+D package (2g): real validate_bytes output accepts the true C+D pairs
    // and rejects swapped expectations on the same folded coverage note.
    const DOCTYPE_ENTITY: &str = r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "2026-12-02T15:04:05Z">]>"#;
    let elem_c = format!(r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#, "\u{00E9}".repeat(130));
    let elem_d = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">&t;</dcterms:modified>"#;
    let plain_body = r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#;
    let rep_cd =
        validate_bytes(&build_early_encoding_zip(9_999, &core_xml_with_elements(Some(DOCTYPE_ENTITY), &format!("{elem_c}{elem_d}")), plain_body));
    assert_eq!(rep_cd.verdict, Verdict::Fail);
    assert_eq!(rep_cd.coverage_notes.len(), 10_000);
    assert_abstain_note("real C+D folded C", &rep_cd, PART, "dcterms:created", CAPTURE);
    assert_abstain_note("real C+D folded D", &rep_cd, PART, "dcterms:modified", ENTITY);
    assert!(
        !rep_cd.coverage_notes.iter().any(|n| note_has_abstain_clause(n, PART, 1, "dcterms:created", ENTITY)),
        "swapped (dcterms:created, unresolved entity) must not match real C+D folded note: {:?}",
        rep_cd.coverage_notes.last()
    );
    assert!(
        !rep_cd.coverage_notes.iter().any(|n| note_has_abstain_clause(n, PART, 1, "dcterms:modified", CAPTURE)),
        "swapped (dcterms:modified, capture budget) must not match real C+D folded note: {:?}",
        rep_cd.coverage_notes.last()
    );
}

fn assert_reports_grade_identically(label: &str, actual: &Report, expected: &Report) {
    assert_eq!(actual.verdict, expected.verdict, "{label}: verdict mismatch");
    assert_eq!(actual.findings.len(), expected.findings.len(), "{label}: findings count mismatch: {:?} vs {:?}", actual.findings, expected.findings);
    for (a, e) in actual.findings.iter().zip(expected.findings.iter()) {
        assert_eq!(
            (&a.rule, a.severity, a.evidence, &a.part, &a.message),
            (&e.rule, e.severity, e.evidence, &e.part, &e.message),
            "{label}: finding mismatch"
        );
    }
    assert_eq!(actual.coverage_notes, expected.coverage_notes, "{label}: coverage_notes mismatch");
    assert_eq!(
        actual.checks_run.contains(&"COREPROP-TIMESTAMP"),
        expected.checks_run.contains(&"COREPROP-TIMESTAMP"),
        "{label}: checks_run mismatch"
    );
}

fn assert_utf16_utf8_disagreement_notes(label: &str, part: &str, enc_label: &str, actual: &[String], plain: &[String]) {
    let expected_decl = format!("{part} declares UTF-8");
    let expected_decoded = format!("decoded as {enc_label}");
    let mut remaining = actual.to_vec();
    let matches: Vec<usize> = remaining
        .iter()
        .enumerate()
        .filter_map(|(i, n)| (n.contains(&expected_decl) && n.contains(&expected_decoded) && n.contains("encoding disagreement")).then_some(i))
        .collect();
    assert_eq!(matches.len(), 1, "{label} ({enc_label}) expected exactly one encoding disagreement note for {part}: {actual:?}");
    remaining.remove(matches[0]);
    assert_eq!(remaining, plain, "{label} ({enc_label}) non-disagreement coverage_notes mismatch");
}

#[test]
fn coreprop_timestamp_literal_crlf_grades_as_lf() {
    // Prefix, suffix, wrapped, and interior literal CRLF placements across Text and CDATA on both
    // carriers grade identically to the corresponding LF value.
    let modified_cases: &[(&str, &str, &str, bool)] = &[
        ("modified prefix CRLF text", "\r\n2026-12-02T15:04:05Z", "\n2026-12-02T15:04:05Z", true),
        ("modified prefix CRLF cdata", "<![CDATA[\r\n2026-12-02T15:04:05Z]]>", "\n2026-12-02T15:04:05Z", true),
        ("modified wrapped suffix CRLF text", "\n  2026-12-02T15:04:05Z\r\n", "\n  2026-12-02T15:04:05Z\n", true),
        ("modified wrapped both CRLF text", "\r\n  2026-12-02T15:04:05Z\r\n", "\n  2026-12-02T15:04:05Z\n", true),
        ("modified wrapped 0sp both CRLF cdata", "<![CDATA[\r\n2026-12-02T15:04:05Z\r\n]]>", "\n2026-12-02T15:04:05Z\n", true),
        // Unmeasured LF placements on modified remain Pass (no new refusal shape minted).
        ("modified unmeasured suffix-only CRLF", "2026-12-02T15:04:05Z\r\n", "2026-12-02T15:04:05Z\n", false),
        ("modified unmeasured interior CRLF after T", "2026-12-02T\r\n15:04:05Z", "2026-12-02T\n15:04:05Z", false),
        ("modified unmeasured interior CRLF replacing T", "2026-12-02\r\n15:04:05Z", "2026-12-02\n15:04:05Z", false),
    ];
    for &(label, crlf_raw, lf_raw, expect_fail) in modified_cases {
        let crlf_report = validate(&doc_with_core_xml(&core_xml_with_modified(crlf_raw)));
        let lf_report = validate(&doc_with_core_xml(&core_xml_with_modified(lf_raw)));
        assert_reports_grade_identically(label, &crlf_report, &lf_report);
        if expect_fail {
            assert_eq!(crlf_report.verdict, Verdict::Fail, "{label}: {crlf_report:?}");
            let f = assert_finding(&crlf_report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
            assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
            assert!(f.message.starts_with("coreprops/dcterms-modified/whitespace:"), "{label}: {:?}", f.message);
        } else {
            assert_eq!(crlf_report.verdict, Verdict::Pass, "{label}: {crlf_report:?}");
            assert!(!has(&crlf_report, "COREPROP-TIMESTAMP"), "{label}: {:?}", crlf_report.findings);
        }
        assert!(crlf_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
    }

    let created_cases: &[(&str, &str, &str, bool)] = &[
        ("created prefix CRLF text", "\r\n2026-12-02T15:04:05Z", "\n2026-12-02T15:04:05Z", true),
        ("created prefix CRLF cdata", "<![CDATA[\r\n2026-12-02T15:04:05Z]]>", "\n2026-12-02T15:04:05Z", true),
        ("created suffix CRLF text", "2026-12-02T15:04:05Z\r\n", "2026-12-02T15:04:05Z\n", true),
        ("created suffix CRLF cdata", "<![CDATA[2026-12-02T15:04:05Z\r\n]]>", "2026-12-02T15:04:05Z\n", true),
        // Unmeasured LF placements on created remain Pass.
        ("created unmeasured wrapped CRLF", "\r\n  2026-12-02T15:04:05Z\r\n", "\n  2026-12-02T15:04:05Z\n", false),
        ("created unmeasured interior CRLF after T", "2026-12-02T\r\n15:04:05Z", "2026-12-02T\n15:04:05Z", false),
    ];
    for &(label, crlf_raw, lf_raw, expect_fail) in created_cases {
        let crlf_report = validate(&doc_with_core_xml(&core_xml_with_created(crlf_raw)));
        let lf_report = validate(&doc_with_core_xml(&core_xml_with_created(lf_raw)));
        assert_reports_grade_identically(label, &crlf_report, &lf_report);
        if expect_fail {
            assert_eq!(crlf_report.verdict, Verdict::Fail, "{label}: {crlf_report:?}");
            let f = assert_finding(&crlf_report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
            assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
            assert!(f.message.starts_with("coreprops/dcterms-created/whitespace:"), "{label}: {:?}", f.message);
        } else {
            assert_eq!(crlf_report.verdict, Verdict::Pass, "{label}: {crlf_report:?}");
            assert!(!has(&crlf_report, "COREPROP-TIMESTAMP"), "{label}: {:?}", crlf_report.findings);
        }
        assert!(crlf_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
    }

    // Source adjacency: markup or a character reference between CR and LF yields two LFs (unmeasured
    // -> Pass), never collapsed into a single LF refusal.
    for (label, inner) in [
        ("CR + comment + LF", "\r<!--c-->\n2026-12-02T15:04:05Z"),
        ("CR + CDATA LF", "\r<![CDATA[\n2026-12-02T15:04:05Z]]>"),
        ("CDATA CR + LF", "<![CDATA[\r]]>\n2026-12-02T15:04:05Z"),
        ("CR + char ref LF", "\r&#10;2026-12-02T15:04:05Z"),
    ] {
        for (carrier, xml) in [("modified", core_xml_with_modified(inner)), ("created", core_xml_with_created(inner))] {
            let report = validate(&doc_with_core_xml(&xml));
            assert_eq!(report.verdict, Verdict::Pass, "{carrier} {label}: {report:?}");
            assert!(!has(&report, "COREPROP-TIMESTAMP"), "{carrier} {label}: {:?}", report.findings);
            assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{carrier} {label}");
        }
    }
}

#[test]
fn coreprop_timestamp_literal_lone_cr_grades_as_lf() {
    let modified_cases: &[(&str, &str, &str, bool)] = &[
        ("modified prefix CR text", "\r2026-12-02T15:04:05Z", "\n2026-12-02T15:04:05Z", true),
        ("modified prefix CR cdata", "<![CDATA[\r2026-12-02T15:04:05Z]]>", "\n2026-12-02T15:04:05Z", true),
        ("modified wrapped suffix CR text", "\n  2026-12-02T15:04:05Z\r", "\n  2026-12-02T15:04:05Z\n", true),
        ("modified wrapped both CR text", "\r  2026-12-02T15:04:05Z\r", "\n  2026-12-02T15:04:05Z\n", true),
        ("modified wrapped 0sp both CR cdata", "<![CDATA[\r2026-12-02T15:04:05Z\r]]>", "\n2026-12-02T15:04:05Z\n", true),
        ("modified unmeasured suffix-only CR", "2026-12-02T15:04:05Z\r", "2026-12-02T15:04:05Z\n", false),
        ("modified unmeasured interior CR after T", "2026-12-02T\r15:04:05Z", "2026-12-02T\n15:04:05Z", false),
        ("modified unmeasured CR+CRLF two LFs", "\r\r\n2026-12-02T15:04:05Z", "\n\n2026-12-02T15:04:05Z", false),
    ];
    for &(label, cr_raw, lf_raw, expect_fail) in modified_cases {
        let cr_report = validate(&doc_with_core_xml(&core_xml_with_modified(cr_raw)));
        let lf_report = validate(&doc_with_core_xml(&core_xml_with_modified(lf_raw)));
        assert_reports_grade_identically(label, &cr_report, &lf_report);
        if expect_fail {
            assert_eq!(cr_report.verdict, Verdict::Fail, "{label}: {cr_report:?}");
            let f = assert_finding(&cr_report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
            assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
            assert!(f.message.starts_with("coreprops/dcterms-modified/whitespace:"), "{label}: {:?}", f.message);
        } else {
            assert_eq!(cr_report.verdict, Verdict::Pass, "{label}: {cr_report:?}");
            assert!(!has(&cr_report, "COREPROP-TIMESTAMP"), "{label}: {:?}", cr_report.findings);
        }
        assert!(cr_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
    }

    let created_cases: &[(&str, &str, &str, bool)] = &[
        ("created prefix CR text", "\r2026-12-02T15:04:05Z", "\n2026-12-02T15:04:05Z", true),
        ("created prefix CR cdata", "<![CDATA[\r2026-12-02T15:04:05Z]]>", "\n2026-12-02T15:04:05Z", true),
        ("created suffix CR text", "2026-12-02T15:04:05Z\r", "2026-12-02T15:04:05Z\n", true),
        ("created suffix CR cdata", "<![CDATA[2026-12-02T15:04:05Z\r]]>", "2026-12-02T15:04:05Z\n", true),
        ("created unmeasured wrapped CR", "\r  2026-12-02T15:04:05Z\r", "\n  2026-12-02T15:04:05Z\n", false),
        ("created unmeasured interior CR after T", "2026-12-02T\r15:04:05Z", "2026-12-02T\n15:04:05Z", false),
    ];
    for &(label, cr_raw, lf_raw, expect_fail) in created_cases {
        let cr_report = validate(&doc_with_core_xml(&core_xml_with_created(cr_raw)));
        let lf_report = validate(&doc_with_core_xml(&core_xml_with_created(lf_raw)));
        assert_reports_grade_identically(label, &cr_report, &lf_report);
        if expect_fail {
            assert_eq!(cr_report.verdict, Verdict::Fail, "{label}: {cr_report:?}");
            let f = assert_finding(&cr_report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
            assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
            assert!(f.message.starts_with("coreprops/dcterms-created/whitespace:"), "{label}: {:?}", f.message);
        } else {
            assert_eq!(cr_report.verdict, Verdict::Pass, "{label}: {cr_report:?}");
            assert!(!has(&cr_report, "COREPROP-TIMESTAMP"), "{label}: {:?}", cr_report.findings);
        }
        assert!(cr_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
    }
}

#[test]
fn coreprop_timestamp_cr_char_ref_stays_distinct_from_literal_line_endings() {
    // Character reference `&#13;` (and hex `&#xD;` / `&#x0D;`) resolves to genuine CR character data
    // and must NOT grade as the measured LF refusal, whereas literal CR/CRLF in the same positions
    // normalize to LF and refuse.
    let modified_pairs: &[(&str, &str, &str)] = &[
        ("modified prefix dec ref vs CRLF", "&#13;2026-12-02T15:04:05Z", "\r\n2026-12-02T15:04:05Z"),
        ("modified prefix hex ref vs CR", "&#xD;2026-12-02T15:04:05Z", "\r2026-12-02T15:04:05Z"),
        ("modified prefix ref+LF vs CRLF", "&#13;\n2026-12-02T15:04:05Z", "\r\n2026-12-02T15:04:05Z"),
        ("modified prefix ref+CRLF vs CRLF", "&#13;\r\n2026-12-02T15:04:05Z", "\r\n2026-12-02T15:04:05Z"),
        ("modified wrapped prefix ref vs CRLF", "&#13;  2026-12-02T15:04:05Z\n", "\r\n  2026-12-02T15:04:05Z\n"),
        ("modified wrapped suffix ref vs CRLF", "\n  2026-12-02T15:04:05Z&#13;", "\n  2026-12-02T15:04:05Z\r\n"),
        ("modified wrapped both refs vs CRLF", "&#13;  2026-12-02T15:04:05Z&#13;", "\r\n  2026-12-02T15:04:05Z\r\n"),
    ];
    for &(label, ref_raw, lit_raw) in modified_pairs {
        let ref_report = validate(&doc_with_core_xml(&core_xml_with_modified(ref_raw)));
        assert_eq!(ref_report.verdict, Verdict::Pass, "{label} (char ref must abstain): {ref_report:?}");
        assert!(!has(&ref_report, "COREPROP-TIMESTAMP"), "{label} (char ref): {:?}", ref_report.findings);
        assert!(ref_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} (char ref)");

        let lit_report = validate(&doc_with_core_xml(&core_xml_with_modified(lit_raw)));
        assert_eq!(lit_report.verdict, Verdict::Fail, "{label} (literal must refuse): {lit_report:?}");
        let f = assert_finding(&lit_report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/whitespace:"), "{label}: {:?}", f.message);
    }

    let created_pairs: &[(&str, &str, &str)] = &[
        ("created prefix dec ref vs CRLF", "&#13;2026-12-02T15:04:05Z", "\r\n2026-12-02T15:04:05Z"),
        ("created prefix hex ref vs CR", "&#x0D;2026-12-02T15:04:05Z", "\r2026-12-02T15:04:05Z"),
        ("created prefix ref+LF vs CRLF", "&#13;\n2026-12-02T15:04:05Z", "\r\n2026-12-02T15:04:05Z"),
        ("created suffix dec ref vs CRLF", "2026-12-02T15:04:05Z&#13;", "2026-12-02T15:04:05Z\r\n"),
        ("created suffix hex ref vs CR", "2026-12-02T15:04:05Z&#xD;", "2026-12-02T15:04:05Z\r"),
        ("created suffix ref+LF vs CRLF", "2026-12-02T15:04:05Z&#13;\n", "2026-12-02T15:04:05Z\r\n"),
    ];
    for &(label, ref_raw, lit_raw) in created_pairs {
        let ref_report = validate(&doc_with_core_xml(&core_xml_with_created(ref_raw)));
        assert_eq!(ref_report.verdict, Verdict::Pass, "{label} (char ref must abstain): {ref_report:?}");
        assert!(!has(&ref_report, "COREPROP-TIMESTAMP"), "{label} (char ref): {:?}", ref_report.findings);
        assert!(ref_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} (char ref)");

        let lit_report = validate(&doc_with_core_xml(&core_xml_with_created(lit_raw)));
        assert_eq!(lit_report.verdict, Verdict::Fail, "{label} (literal must refuse): {lit_report:?}");
        let f = assert_finding(&lit_report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{label}");
        assert!(f.message.starts_with("coreprops/dcterms-created/whitespace:"), "{label}: {:?}", f.message);
    }

    // Interior `&#13;` abstains on both carriers as on the base head.
    for (carrier, xml) in [
        ("modified interior ref", core_xml_with_modified("2026-12-02T&#13;15:04:05Z")),
        ("created interior ref", core_xml_with_created("2026-12-02T&#13;15:04:05Z")),
    ] {
        let report = validate(&doc_with_core_xml(&xml));
        assert_eq!(report.verdict, Verdict::Pass, "{carrier}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{carrier}: {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{carrier}");
    }
}

#[test]
fn coreprop_timestamp_crlf_straddling_capture_cap_follows_normalized_stream() {
    // 1. Measured wrapped-whitespace shape whose trailing CRLF straddles the 256-byte capture cap:
    // raw = 1 + 234 + 20 + 2 = 257 bytes (CR at byte 255, LF at byte 256); normalized = 256 bytes.
    let wrapped_straddle = format!("\n{}2026-12-02T15:04:05Z\r\n", " ".repeat(234));
    let wrapped_lf = format!("\n{}2026-12-02T15:04:05Z\n", " ".repeat(234));
    assert_eq!(wrapped_straddle.len(), 257);
    assert_eq!(wrapped_lf.len(), 256);
    let r_straddle = validate(&doc_with_core_xml(&core_xml_with_modified(&wrapped_straddle)));
    let r_lf = validate(&doc_with_core_xml(&core_xml_with_modified(&wrapped_lf)));
    assert_reports_grade_identically("wrapped trailing CRLF straddle (257 raw -> 256 norm)", &r_straddle, &r_lf);
    assert_eq!(r_straddle.verdict, Verdict::Fail, "{r_straddle:?}");
    let f = assert_finding(&r_straddle, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
    assert!(f.message.starts_with("coreprops/dcterms-modified/whitespace:"), "{:?}", f.message);
    assert!(r_straddle.checks_run.contains(&"COREPROP-TIMESTAMP"));

    // Both ends CRLF (raw 258 -> normalized 256) also fits cleanly within the cap and refuses.
    let wrapped_both = format!("\r\n{}2026-12-02T15:04:05Z\r\n", " ".repeat(234));
    assert_eq!(wrapped_both.len(), 258);
    let r_both = validate(&doc_with_core_xml(&core_xml_with_modified(&wrapped_both)));
    assert_reports_grade_identically("wrapped double CRLF (258 raw -> 256 norm)", &r_both, &r_lf);

    // One byte longer after normalization (258 raw -> 257 normalized) genuinely exceeds the cap.
    let wrapped_over = format!("\n{}2026-12-02T15:04:05Z\r\n", " ".repeat(235));
    let r_over = validate(&doc_with_core_xml(&core_xml_with_modified(&wrapped_over)));
    assert_eq!(r_over.verdict, Verdict::Incomplete, "{r_over:?}");
    assert!(!has(&r_over, "COREPROP-TIMESTAMP"));
    assert!(!r_over.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_abstain_note("wrapped 257 normalized bytes", &r_over, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");

    // 2. Unprobed value with CRLF straddling bytes 255..257 (257 raw -> 256 normalized) does NOT
    // truncate (Pass + checks_run), whereas `&#13;\n` yields 257 bytes and truncates (Incomplete).
    let digits_crlf = format!("{}\r\n", "1".repeat(255));
    let digits_crlf_cdata = format!("<![CDATA[{}]]>", digits_crlf);
    let digits_ref_lf = format!("{}&#13;\n", "1".repeat(255));
    for (label, raw_text, raw_cdata, raw_ref, elem, build) in [
        (
            "modified",
            digits_crlf.as_str(),
            digits_crlf_cdata.as_str(),
            digits_ref_lf.as_str(),
            "dcterms:modified",
            core_xml_with_modified as fn(&str) -> String,
        ),
        (
            "created",
            digits_crlf.as_str(),
            digits_crlf_cdata.as_str(),
            digits_ref_lf.as_str(),
            "dcterms:created",
            core_xml_with_created as fn(&str) -> String,
        ),
    ] {
        for (kind, payload) in [("text", raw_text), ("cdata", raw_cdata)] {
            let report = validate(&doc_with_core_xml(&build(payload)));
            assert_eq!(report.verdict, Verdict::Pass, "{label} {kind} 255+'\\r\\n' must not truncate: {report:?}");
            assert!(report.findings.is_empty(), "{label} {kind}: {:?}", report.findings);
            assert_eq!(
                report.coverage_notes,
                vec![format!(
                    "docProps/core.xml contains a {elem} value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for that value"
                )],
                "{label} {kind}: {:?}",
                report.coverage_notes
            );
            assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} {kind}");
        }

        let ref_report = validate(&doc_with_core_xml(&build(raw_ref)));
        assert_eq!(ref_report.verdict, Verdict::Incomplete, "{label} 255+'&#13;\\n' must truncate: {ref_report:?}");
        assert!(!has(&ref_report, "COREPROP-TIMESTAMP"), "{label} ref: {:?}", ref_report.findings);
        assert!(!ref_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} ref");
        assert_abstain_note(&format!("{label} 255+'&#13;\\n'"), &ref_report, "docProps/core.xml", elem, "exceeds the capture budget");
    }

    // 3. Overflow-length collisions with G82 (300 normalized bytes) or G86 (280 normalized bytes)
    // containing a straddling or overflow CRLF must NEVER mint a measured overlong refusal.
    for (label, value) in [
        ("G82-len straddling CRLF", format!("{}\r\n{}", "1".repeat(255), "1".repeat(44))),
        ("G82-len overflow CRLF", format!("{}\r\n{}", "1".repeat(256), "1".repeat(43))),
        ("G86-len straddling CRLF", format!("2026-12-02T15:04:05Z{}\r\n{}", "1".repeat(235), "1".repeat(24))),
        ("G86-len overflow CRLF", format!("2026-12-02T15:04:05Z{}\r\n{}", "1".repeat(236), "1".repeat(23))),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(&value)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
        assert_abstain_note(label, &report, "docProps/core.xml", "dcterms:modified", "exceeds the capture budget");
    }
}

#[test]
fn coreprop_timestamp_ns_decl_cap_retains_completed_prefix() {
    let mut flood_decls = String::with_capacity(257 * 30);
    for i in 0..257 {
        let _ = write!(flood_decls, r#" xmlns:f{i}="urn:wordcraft:f{i}""#);
    }

    // Completed prefix (canonical created + modified with nested child) followed by an element
    // exceeding the reader's 256-declaration per-element cap: grade the completed prefix and
    // report namespace-budget loss rather than misreporting the part as malformed.
    let completed_prefix_body = format!(
        concat!(
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/></dcterms:modified>"#,
            r#"<probe:flood{flood_decls}/>"#,
        ),
        flood_decls = flood_decls,
    );
    let report = validate(&doc_with_core_xml(&core_xml_with_elements(None, &completed_prefix_body)));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
    let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{f:?}");
    assert!(f.message.starts_with("coreprops/dcterms-modified/nested-child:"), "{:?}", f.message);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("docProps/core.xml") && n.contains("exceeded the XML namespace budget")),
        "expected namespace-budget coverage note for docProps/core.xml, got {:?}",
        report.coverage_notes
    );
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains("docProps/core.xml") && n.contains("does not parse; COREPROP-TIMESTAMP was not checked")),
        "must not report docProps/core.xml as malformed when stopped on reader namespace cap: {:?}",
        report.coverage_notes
    );
    assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");

    // When the declaration cap is hit while a timestamp element is still open, only timestamps
    // completed before that element are graded; the unclosed element is omitted from the prefix.
    let open_ts_body = format!(
        concat!(
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z<probe:child/><probe:flood{flood_decls}/></dcterms:modified>"#,
        ),
        flood_decls = flood_decls,
    );
    let open_report = validate(&doc_with_core_xml(&core_xml_with_elements(None, &open_ts_body)));
    assert_eq!(open_report.verdict, Verdict::Incomplete, "open timestamp at cap: {open_report:?}");
    assert!(open_report.findings.is_empty(), "open timestamp and flood must not emit findings: {:?}", open_report.findings);
    assert!(
        open_report.coverage_notes.iter().any(|n| n.contains("docProps/core.xml") && n.contains("exceeded the XML namespace budget")),
        "open timestamp at cap: expected namespace-budget note, got {:?}",
        open_report.coverage_notes
    );
    assert!(
        !open_report
            .coverage_notes
            .iter()
            .any(|n| n.contains("docProps/core.xml") && n.contains("does not parse; COREPROP-TIMESTAMP was not checked")),
        "open timestamp at cap: must not report malformed: {:?}",
        open_report.coverage_notes
    );
    assert!(!open_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "open timestamp at cap: {open_report:?}");
}

fn build_f30_n6_archive(body: &str) -> Vec<u8> {
    let f30 = include_bytes!("../../corpus/calibration/30-coreprop-timestamp-control.docx");
    const F6_DOCTYPE: &str = r#"<!DOCTYPE cp:coreProperties [<!ENTITY t "dcterms:W3CDTF">]>"#;
    const ORIG_PAIR: &str = concat!(
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
    );

    rewrite_zip_member(f30, "docProps/core.xml", |bytes| {
        let xml = String::from_utf8(bytes).expect("utf-8 core.xml");
        assert!(xml.contains("<cp:coreProperties "), "expected root in fixture 30");
        assert!(xml.contains(ORIG_PAIR), "expected original timestamp pair in fixture 30");
        xml.replacen("<cp:coreProperties ", &format!("{F6_DOCTYPE}<cp:coreProperties "), 1).replacen(ORIG_PAIR, body, 1).into_bytes()
    })
}

fn assert_disclosure_sets_match(label: &str, a: &Report, b: &Report) {
    use std::collections::BTreeSet;

    let set_a: BTreeSet<&str> = a.coverage_notes.iter().map(String::as_str).collect();
    let set_b: BTreeSet<&str> = b.coverage_notes.iter().map(String::as_str).collect();
    assert_eq!(set_a, set_b, "{label}: disclosure set must be order-independent");
}

fn assert_n6_doctype_withheld_base(label: &str, rep: &Report, expected_note_count: usize) {
    assert_eq!(rep.verdict, Verdict::Fail, "{label}: {rep:?}");
    assert_eq!(rep.findings.len(), 1, "{label}: {:?}", rep.findings);
    let f = assert_finding(rep, "XML-DOCTYPE", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{label}");
    assert!(!has(rep, "COREPROP-TIMESTAMP"), "{label}: {:?}", rep.findings);
    assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {rep:?}");
    assert!(
        rep.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")),
        "{label}: expected DOCTYPE subset note, got {:?}",
        rep.coverage_notes
    );
    assert_eq!(rep.coverage_notes.len(), expected_note_count, "{label}: {:?}", rep.coverage_notes);
}

/// Issue #11917 / Astra finding N6: a nested unresolved entity reference inside `dcterms:modified`
/// (`<dc:title>&t;</dc:title>`) paired with an independent `dcterms:created` coverage loss (empty
/// child `<dc:title/>` or 300 ASCII digits) must disclose every independent coverage loss in both
/// sibling orders with an identical disclosure set, while preserving `XML-DOCTYPE`, zero
/// `COREPROP-TIMESTAMP` findings, and withheld completion.
#[test]
fn n6_nested_unresolved_entity_and_independent_created_loss_disclosed_in_both_orders() {
    let mod_nested_ref = r#"<dcterms:modified xsi:type="dcterms:W3CDTF"><dc:title>&t;</dc:title></dcterms:modified>"#;
    let cre_empty_child = r#"<dcterms:created xsi:type="dcterms:W3CDTF"><dc:title/></dcterms:created>"#;
    let cre_300_digits = format!(r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#, "1".repeat(300));

    for (variant, created_elem, created_detail) in [
        ("empty nested child", cre_empty_child, "contains a nested child element"),
        ("300 ASCII digits", cre_300_digits.as_str(), "exceeds the capture budget"),
    ] {
        let rep_mod_first = validate_bytes(&build_f30_n6_archive(&format!("{mod_nested_ref}{created_elem}")));
        let rep_cre_first = validate_bytes(&build_f30_n6_archive(&format!("{created_elem}{mod_nested_ref}")));

        for (order, rep) in [("modified first", &rep_mod_first), ("created first", &rep_cre_first)] {
            let label = format!("N6 {variant} ({order})");
            assert_n6_doctype_withheld_base(&label, rep, 3);
            assert_abstain_note(&label, rep, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
            assert_abstain_note(&label, rep, "docProps/core.xml", "dcterms:created", created_detail);
        }

        assert_disclosure_sets_match(&format!("N6 {variant}"), &rep_mod_first, &rep_cre_first);
    }
}

/// Issue #11917 / Astra finding N6 extended boundaries: three distinct `(carrier, reason)` losses
/// together, repeated identical losses sharing one counted note per `(carrier, reason)`, and the
/// 5,003-empty-modified prefix all preserve order-independent disclosure sets.
#[test]
fn n6_multiple_repeated_and_overflow_prefixed_losses_are_order_independent() {
    let mod_nested_ref = r#"<dcterms:modified xsi:type="dcterms:W3CDTF"><dc:title>&t;</dc:title></dcterms:modified>"#;
    let cre_empty_child = r#"<dcterms:created xsi:type="dcterms:W3CDTF"><dc:title/></dcterms:created>"#;
    let cre_300_digits = format!(r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#, "1".repeat(300));

    let rep_all_fwd = validate_bytes(&build_f30_n6_archive(&format!("{mod_nested_ref}{cre_empty_child}{cre_300_digits}")));
    let rep_all_rev = validate_bytes(&build_f30_n6_archive(&format!("{cre_300_digits}{cre_empty_child}{mod_nested_ref}")));
    for (label, rep) in [("three distinct forward", &rep_all_fwd), ("three distinct reverse", &rep_all_rev)] {
        assert_n6_doctype_withheld_base(label, rep, 4);
        assert_abstain_note(label, rep, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
        assert_abstain_note(label, rep, "docProps/core.xml", "dcterms:created", "contains a nested child element");
        assert_abstain_note(label, rep, "docProps/core.xml", "dcterms:created", "exceeds the capture budget");
    }
    assert_disclosure_sets_match("N6 three distinct losses", &rep_all_fwd, &rep_all_rev);

    let rep_dup_mod_first = validate_bytes(&build_f30_n6_archive(&format!("{mod_nested_ref}{mod_nested_ref}{cre_empty_child}{cre_empty_child}")));
    let rep_dup_cre_first = validate_bytes(&build_f30_n6_archive(&format!("{cre_empty_child}{cre_empty_child}{mod_nested_ref}{mod_nested_ref}")));
    for (label, rep) in [("dup mod first", &rep_dup_mod_first), ("dup cre first", &rep_dup_cre_first)] {
        assert_n6_doctype_withheld_base(label, rep, 3);
        assert_abstain_note_count(label, rep, "docProps/core.xml", 2, "dcterms:modified", "contains an unresolved entity reference");
        assert_abstain_note_count(label, rep, "docProps/core.xml", 2, "dcterms:created", "contains a nested child element");
    }
    assert_disclosure_sets_match("N6 repeated losses", &rep_dup_mod_first, &rep_dup_cre_first);

    let empty_prefix = r#"<dcterms:modified xsi:type="dcterms:W3CDTF"/>"#.repeat(5_003);
    let rep_pfx_mod_first = validate_bytes(&build_f30_n6_archive(&format!("{empty_prefix}{mod_nested_ref}{cre_300_digits}")));
    let rep_pfx_cre_first = validate_bytes(&build_f30_n6_archive(&format!("{empty_prefix}{cre_300_digits}{mod_nested_ref}")));
    for (label, rep) in [("5003 prefix mod first", &rep_pfx_mod_first), ("5003 prefix cre first", &rep_pfx_cre_first)] {
        assert_eq!(rep.verdict, Verdict::Fail, "{label}");
        assert_eq!(rep.findings.iter().filter(|f| f.rule == "COREPROP-TIMESTAMP").count(), 5_000, "{label}");
        assert!(has(rep, "XML-DOCTYPE"), "{label}");
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
        assert_eq!(rep.coverage_notes.iter().filter(|n| n.contains("more than 5000 COREPROP-TIMESTAMP findings")).count(), 1, "{label}");
        assert_abstain_note(label, rep, "docProps/core.xml", "dcterms:modified", "contains an unresolved entity reference");
        assert_abstain_note(label, rep, "docProps/core.xml", "dcterms:created", "exceeds the capture budget");
        assert!(rep.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")), "{label}");
        assert_eq!(rep.coverage_notes.len(), 4, "{label}: {:?}", rep.coverage_notes);
    }
    assert_disclosure_sets_match("N6 with 5003 prefix", &rep_pfx_mod_first, &rep_pfx_cre_first);
}

#[test]
fn coreprop_double_bom_with_doctype_matches_plain_and_single_bom() {
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let core_body = |modified: &str| {
        format!(
            concat!(
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{modified}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            modified = modified,
        )
    };
    let make_report = |raw_core: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, raw_core);
        let root_rels = rels_xml(&format!(
            concat!(
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            ),
            REL_CORE_PROPS = REL_CORE_PROPS,
        ));
        d.set("_rels/.rels", root_rels);
        validate(&d)
    };
    let utf16_bom2 = |xml: &str, le: bool| -> Vec<u8> {
        let prefix: [u8; 4] = if le { [0xFF, 0xFE, 0xFF, 0xFE] } else { [0xFE, 0xFF, 0xFE, 0xFF] };
        prefix.into_iter().chain(xml.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() })).collect()
    };

    // Bare and subset DOCTYPE (with and without XML declaration), clean and refused timestamps:
    // UTF-8 single/double BOMs (and UTF-16LE/BE without `encoding="UTF-8"`) match plain reports
    // identically. When UTF-16LE/BE carries `encoding="UTF-8"`, double BOM matches single BOM
    // identically and differs from plain only by the intentional encoding-disagreement note (and
    // `Pass` -> `Incomplete`, preserving `Fail`).
    let decl = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    let bare_clean_decl = format!("{decl}<!DOCTYPE cp:coreProperties>{}", core_body("2026-12-02T15:04:05Z"));
    let bare_clean_nodecl = format!("<!DOCTYPE cp:coreProperties>{}", core_body("2026-12-02T15:04:05Z"));
    let bare_bad_decl = format!("{decl}<!DOCTYPE cp:coreProperties>{}", core_body("garbage"));
    let subset_bad_decl = format!(r#"{decl}<!DOCTYPE cp:coreProperties [<!ENTITY e "v">]>{}"#, core_body("garbage"));

    for (label, xml, expect_verdict, expect_checked) in [
        ("bare DOCTYPE + decl + clean", &bare_clean_decl, Verdict::Pass, true),
        ("bare DOCTYPE + no decl + clean", &bare_clean_nodecl, Verdict::Pass, true),
        ("bare DOCTYPE + decl + refused", &bare_bad_decl, Verdict::Fail, true),
        ("subset DOCTYPE + decl + refused", &subset_bad_decl, Verdict::Fail, false),
    ] {
        let plain = make_report(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, expect_verdict, "{label} plain: {plain:?}");
        assert_eq!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), expect_checked, "{label} plain: {plain:?}");
        assert!(!has(&plain, "XML-MALFORMED"), "{label} plain: {:?}", plain.findings);

        let bom1 = make_report([UTF8_BOM, xml.as_bytes()].concat());
        let bom2 = make_report([UTF8_BOM, UTF8_BOM, xml.as_bytes()].concat());
        let utf16_bom1 = |s: &str, le: bool| -> Vec<u8> {
            let prefix: [u8; 2] = if le { [0xFF, 0xFE] } else { [0xFE, 0xFF] };
            prefix.into_iter().chain(s.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() })).collect()
        };
        let utf16_le_1 = make_report(utf16_bom1(xml, true));
        let utf16_be_1 = make_report(utf16_bom1(xml, false));
        let utf16_le = make_report(utf16_bom2(xml, true));
        let utf16_be = make_report(utf16_bom2(xml, false));

        for (variant, rep) in [("bom1", &bom1), ("bom2", &bom2)] {
            assert_reports_grade_identically(&format!("{label} ({variant})"), rep, &plain);
            assert_eq!(rep.checks_run, plain.checks_run, "{label} ({variant}) checks_run mismatch");
        }
        if xml.contains(r#"encoding="UTF-8""#) {
            for (enc_label, rep1, rep2) in [("UTF-16LE", &utf16_le_1, &utf16_le), ("UTF-16BE", &utf16_be_1, &utf16_be)] {
                assert_reports_grade_identically(&format!("{label} ({enc_label}-bom2 vs bom1)"), rep2, rep1);
                assert_eq!(rep2.findings, plain.findings, "{label} ({enc_label}) findings mismatch");
                assert_eq!(rep2.checks_run, plain.checks_run, "{label} ({enc_label}) checks_run mismatch");
                let expected_verdict = if plain.verdict == Verdict::Fail { Verdict::Fail } else { Verdict::Incomplete };
                assert_eq!(rep2.verdict, expected_verdict, "{label} ({enc_label}): {rep2:?}");
                assert_eq!(rep2.coverage_notes.len(), plain.coverage_notes.len() + 1, "{label} ({enc_label}) notes: {:?}", rep2.coverage_notes);
                assert_utf16_utf8_disagreement_notes(label, "docProps/core.xml", enc_label, &rep2.coverage_notes, &plain.coverage_notes);
            }
        } else {
            for (variant, rep) in
                [("utf16le-bom1", &utf16_le_1), ("utf16be-bom1", &utf16_be_1), ("utf16le-bom2", &utf16_le), ("utf16be-bom2", &utf16_be)]
            {
                assert_reports_grade_identically(&format!("{label} ({variant})"), rep, &plain);
                assert_eq!(rep.checks_run, plain.checks_run, "{label} ({variant}) checks_run mismatch");
            }
        }
    }

    // Malformed DOCTYPE spellings behind a double BOM still fail to parse identically to plain.
    for bad_dt in ["<!doctype cp:coreProperties>", r#"<!DOCTYPE[<!ENTITY e "v">]>"#, "<!DOCTYPE cp:coreProperties GARBAGE>"] {
        let xml = format!("{decl}{bad_dt}{}", core_body("2026-12-02T15:04:05Z"));
        let plain = make_report(xml.as_bytes().to_vec());
        let bom2 = make_report([UTF8_BOM, UTF8_BOM, xml.as_bytes()].concat());
        assert_eq!(plain.verdict, Verdict::Incomplete, "{bad_dt} plain: {plain:?}");
        assert!(plain.coverage_notes.iter().any(|n| n.contains("does not parse; COREPROP-TIMESTAMP was not checked")), "{bad_dt}: {plain:?}");
        assert_reports_grade_identically(&format!("malformed {bad_dt} bom2"), &bom2, &plain);
    }

    // Triple UTF-8 BOM leaves a second U+FEFF as non-whitespace prolog text; both check_xml and
    // parse_coreprops_timestamps reject it consistently.
    let bom3 = make_report([UTF8_BOM, UTF8_BOM, UTF8_BOM, bare_clean_decl.as_bytes()].concat());
    assert!(has(&bom3, "XML-MALFORMED"), "bom3 should be rejected by check_xml: {bom3:?}");
    assert!(!bom3.checks_run.contains(&"COREPROP-TIMESTAMP"), "bom3: {bom3:?}");
}

#[test]
fn coreprop_bom_multiplicity_matches_namespace_budget_boundary() {
    let make_report = |raw_core: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, raw_core);
        let root_rels = rels_xml(&format!(
            concat!(
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            ),
            REL_CORE_PROPS = REL_CORE_PROPS,
        ));
        d.set("_rels/.rels", root_rels);
        validate(&d)
    };
    let encode_variants = |xml: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
        let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(xml.bytes()).collect();
        let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
    };
    let boundary_xml = |with_doctype: bool, a_count: usize, value: &str| {
        let doctype = if with_doctype { "<!DOCTYPE cp:coreProperties>" } else { "" };
        let uri_tail = "a".repeat(a_count);
        let padding = r#"<p x:a=""/>"#.repeat(40);
        format!(
            concat!(
                "{doctype}",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:x="urn:{uri_tail}" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                "{padding}",
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{value}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            doctype = doctype,
            uri_tail = uri_tail,
            padding = padding,
            value = value,
        )
    };

    // Counterexamples right at the namespace_work boundary (plus just-within-budget controls):
    // 0, 1, and 2 leading BOMs must agree identically across UTF-8, UTF-16LE, and UTF-16BE.
    let pass_exhausted = boundary_xml(true, 515, "2026-12-02T15:04:05Z");
    let fail_exhausted = boundary_xml(true, 506, "garbage");
    let pass_within = boundary_xml(true, 514, "2026-12-02T15:04:05Z");
    let fail_within = boundary_xml(true, 505, "garbage");
    let no_doctype_exhausted = boundary_xml(false, 496, "2026-12-02T15:04:05Z");

    for (label, xml, expect_verdict, expect_checked, expect_ns_note) in [
        ("boundary Pass-vs-Incomplete (515a)", &pass_exhausted, Verdict::Incomplete, false, true),
        ("boundary Incomplete-vs-Fail (506a)", &fail_exhausted, Verdict::Incomplete, false, true),
        ("just within budget Pass (514a)", &pass_within, Verdict::Pass, true, false),
        ("just within budget Fail (505a)", &fail_within, Verdict::Fail, true, false),
        ("no-DOCTYPE boundary (496a)", &no_doctype_exhausted, Verdict::Incomplete, false, true),
    ] {
        let plain = make_report(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, expect_verdict, "{label} plain: {plain:?}");
        assert_eq!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), expect_checked, "{label} plain: {plain:?}");
        assert_eq!(
            plain.coverage_notes.iter().any(|n| n.contains("exceeded the XML namespace budget")),
            expect_ns_note,
            "{label} plain notes: {:?}",
            plain.coverage_notes
        );

        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(xml, bom_count) {
                let rep = make_report(bytes);
                let tag = format!("{label} ({enc}, bom={bom_count})");
                assert_reports_grade_identically(&tag, &rep, &plain);
                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }

    // Three leading BOMs remain non-whitespace prolog text (XML-MALFORMED, check withheld) in all three encodings.
    for (enc, bytes) in encode_variants(&pass_exhausted, 3) {
        let rep = make_report(bytes);
        assert!(has(&rep, "XML-MALFORMED"), "bom=3 ({enc}) should be XML-MALFORMED: {rep:?}");
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "bom=3 ({enc}): {rep:?}");
    }
}

#[test]
fn coreprop_bomless_utf16_leading_whitespace_matches_bom_forms_at_budget_boundary() {
    let make_report = |raw_core: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, raw_core);
        let root_rels = rels_xml(&format!(
            concat!(
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            ),
            REL_CORE_PROPS = REL_CORE_PROPS,
        ));
        d.set("_rels/.rels", root_rels);
        validate(&d)
    };
    let encode_variants = |xml: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
        let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(xml.bytes()).collect();
        let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
    };
    let boundary_xml = |leading_ws: &str, with_doctype: bool, a_count: usize, value: &str| {
        let doctype = if with_doctype { "<!DOCTYPE cp:coreProperties>" } else { "" };
        let uri_tail = "a".repeat(a_count);
        let padding = r#"<p x:a=""/>"#.repeat(40);
        format!(
            concat!(
                "{leading_ws}{doctype}",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:x="urn:{uri_tail}" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                "{padding}",
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{value}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            leading_ws = leading_ws,
            doctype = doctype,
            uri_tail = uri_tail,
            padding = padding,
            value = value,
        )
    };

    // Review reproduction shape: leading LF at the exact namespace_work boundary (515 exhausted:
    // 20,800 budget vs 20,801 work; 514 within budget: 20,784 vs 20,761, 23 units left), plus
    // refused-value, no-DOCTYPE, and all four XML 1.0 whitespace characters (SP, TAB, CR, LF).
    let cases = [
        ("LF boundary exhausted (515a)", boundary_xml("\n", true, 515, "2026-12-02T15:04:05Z"), Verdict::Incomplete, false, true),
        ("LF just within budget Pass (514a)", boundary_xml("\n", true, 514, "2026-12-02T15:04:05Z"), Verdict::Pass, true, false),
        ("LF refused exhausted (507a)", boundary_xml("\n", true, 507, "garbage"), Verdict::Incomplete, false, true),
        ("LF refused within budget Fail (506a)", boundary_xml("\n", true, 506, "garbage"), Verdict::Fail, true, false),
        ("LF no-DOCTYPE exhausted (497a)", boundary_xml("\n", false, 497, "2026-12-02T15:04:05Z"), Verdict::Incomplete, false, true),
        ("LF no-DOCTYPE within budget Pass (496a)", boundary_xml("\n", false, 496, "2026-12-02T15:04:05Z"), Verdict::Pass, true, false),
        ("SP leading Pass", boundary_xml(" ", true, 514, "2026-12-02T15:04:05Z"), Verdict::Pass, true, false),
        ("TAB leading exhausted", boundary_xml("\t", true, 515, "2026-12-02T15:04:05Z"), Verdict::Incomplete, false, true),
        ("CR leading Fail", boundary_xml("\r", true, 506, "garbage"), Verdict::Fail, true, false),
        ("mixed SP/TAB/CR/LF Pass", boundary_xml(" \t\r\n", false, 10, "2026-12-02T15:04:05Z"), Verdict::Pass, true, false),
        ("mixed SP/TAB/CR/LF Fail", boundary_xml(" \t\r\n", false, 10, "garbage"), Verdict::Fail, true, false),
    ];

    for (label, xml, expect_verdict, expect_checked, expect_ns_note) in &cases {
        let plain = make_report(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, *expect_verdict, "{label} plain: {plain:?}");
        assert_eq!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), *expect_checked, "{label} plain: {plain:?}");
        assert_eq!(
            plain.coverage_notes.iter().any(|n| n.contains("exceeded the XML namespace budget")),
            *expect_ns_note,
            "{label} plain notes: {:?}",
            plain.coverage_notes
        );

        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(xml, bom_count) {
                let rep = make_report(bytes.clone());
                let tag = format!("{label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" {
                    // Accepted limitation under the scope cut: genuine BOM-less UTF-16 with
                    // leading XML whitespace is missed and takes the UTF-8 fallback (in this
                    // supported Transitional package context where `check_xml` is reached on the
                    // selected core part within byte limits: safe-direction failure matching
                    // 1/2-BOM UTF-8 on those raw bytes).
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &make_report);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    // Leading LF before an XML declaration is misplaced markup (XML-MALFORMED without
    // XML-INVALID-CHAR) identically across UTF-8 (0/1/2) and BOM-bearing UTF-16 (1/2), while
    // BOM-less UTF-16 (0) takes the UTF-8 fallback under the scope cut.
    let misplaced_decl = format!("\n<?xml version=\"1.0\"?>{}", boundary_xml("", false, 0, "2026-12-02T15:04:05Z"));
    let plain_decl = make_report(misplaced_decl.as_bytes().to_vec());
    assert!(has(&plain_decl, "XML-MALFORMED"), "misplaced decl plain: {plain_decl:?}");
    assert!(!has(&plain_decl, "XML-INVALID-CHAR"), "misplaced decl plain: {plain_decl:?}");
    assert!(!plain_decl.checks_run.contains(&"COREPROP-TIMESTAMP"), "misplaced decl plain: {plain_decl:?}");
    for bom_count in 0..=2 {
        for (enc, bytes) in encode_variants(&misplaced_decl, bom_count) {
            let rep = make_report(bytes.clone());
            let tag = format!("LF before XMLDecl ({enc}, bom={bom_count})");
            if bom_count == 0 && enc != "utf8" {
                assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &make_report);
            } else {
                assert_reports_grade_identically(&tag, &rep, &plain_decl);
                assert_eq!(rep.checks_run, plain_decl.checks_run, "{tag} checks_run mismatch");
            }
        }
    }

    // Three BOMs before leading LF remain XML-MALFORMED with check withheld in all encodings.
    for (enc, bytes) in encode_variants(&cases[0].1, 3) {
        let rep = make_report(bytes);
        assert!(has(&rep, "XML-MALFORMED"), "LF bom=3 ({enc}): {rep:?}");
        assert!(!has(&rep, "XML-INVALID-CHAR"), "LF bom=3 ({enc}): {rep:?}");
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "LF bom=3 ({enc}): {rep:?}");
    }

    // Truncated BOM-bearing UTF-16LE/BE (1/2 BOMs) with leading LF + DOCTYPE recovers the DOCTYPE
    // via decoded_prefix; BOM-less UTF-16 (0) with leading LF takes the UTF-8 fallback.
    let trunc_xml = boundary_xml("\n", true, 0, "2026-12-02T15:04:05Z");
    for bom_count in 0..=2 {
        for (enc, mut bytes) in encode_variants(&trunc_xml, bom_count).into_iter().skip(1) {
            bytes.push(0x00);
            let rep = make_report(bytes.clone());
            if bom_count == 0 {
                assert_bomless_non_at_zero_fallback(&format!("truncated LF {enc} bom=0"), &bytes, &rep, &make_report);
            } else {
                assert!(has(&rep, "XML-MALFORMED"), "truncated LF {enc} bom={bom_count}: {rep:?}");
                assert!(has(&rep, "XML-DOCTYPE"), "truncated LF {enc} bom={bom_count} should recover DOCTYPE: {rep:?}");
                assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "truncated LF {enc} bom={bom_count}: {rep:?}");
            }
        }
    }

    // Control: UTF-8 containing a stray NUL after a leading space is NOT misclassified as UTF-16LE.
    let stray_nul = format!(" \0{}", boundary_xml("", false, 0, "2026-12-02T15:04:05Z"));
    let rep_nul = make_report(stray_nul.into_bytes());
    assert!(has(&rep_nul, "XML-INVALID-CHAR"), "stray NUL control: {rep_nul:?}");
    assert!(!rep_nul.checks_run.contains(&"COREPROP-TIMESTAMP"), "stray NUL control: {rep_nul:?}");
}

#[test]
fn coreprop_rels_bom_multiplicity_preserves_selection_at_namespace_budget_boundary() {
    let make_report = |raw_rels: Vec<u8>, core_value: &str| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified(core_value));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let encode_variants = |xml: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
        let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(xml.bytes()).collect();
        let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
    };
    let boundary_rels = |leading_ws: &str, a_count: usize| {
        let uri_tail = "a".repeat(a_count);
        let mut extra_attrs = String::new();
        for i in 0..36 {
            let _ = write!(extra_attrs, r#" x:a{i:02}="""#);
        }
        format!(
            concat!(
                "{leading_ws}",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:{uri_tail}">"#,
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"{extra_attrs}/>"#,
                r#"</Relationships>"#,
            ),
            leading_ws = leading_ws,
            uri_tail = uri_tail,
            REL_CORE_PROPS = REL_CORE_PROPS,
            extra_attrs = extra_attrs,
        )
    };

    // 36 bound x:* attributes on the core relationship:
    // - no leading ws, a_count=574: 1,300 counted bytes => 20,800 budget vs 20,808 work (exhausted;
    //   spurious 2-BOM text.len() budget of 20,848 flips core-part selection to Pass/Fail at base).
    // - no leading ws, a_count=573: 1,299 counted bytes => 20,784 budget vs 20,772 work (12 units left).
    // - leading LF, a_count=575: 1,302 counted bytes => 20,832 budget vs 20,844 work (exhausted;
    //   spurious 2-BOM budget of 20,880 flips selection, and BOM-less UTF-16 must also decode the LF).
    // - leading LF, a_count=574: 1,301 counted bytes => 20,816 budget vs 20,808 work (8 units left).
    let decl = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    let cases = [
        ("rels exhausted clean core (574a)", boundary_rels("", 574), "2026-12-02T15:04:05Z", Verdict::Incomplete, false),
        ("rels exhausted refused core (574a)", boundary_rels("", 574), "garbage", Verdict::Incomplete, false),
        ("rels within budget clean core (573a)", boundary_rels("", 573), "2026-12-02T15:04:05Z", Verdict::Pass, true),
        ("rels within budget refused core (573a)", boundary_rels("", 573), "garbage", Verdict::Fail, true),
        ("XMLDecl rels exhausted clean core (618a)", boundary_rels(decl, 618), "2026-12-02T15:04:05Z", Verdict::Incomplete, false),
        ("XMLDecl rels within budget clean core (617a)", boundary_rels(decl, 617), "2026-12-02T15:04:05Z", Verdict::Pass, true),
        ("LF rels exhausted clean core (575a)", boundary_rels("\n", 575), "2026-12-02T15:04:05Z", Verdict::Incomplete, false),
        ("LF rels within budget clean core (574a)", boundary_rels("\n", 574), "2026-12-02T15:04:05Z", Verdict::Pass, true),
    ];

    for (label, rels, core_value, expect_verdict, expect_checked) in &cases {
        let plain = make_report(rels.as_bytes().to_vec(), core_value);
        assert_eq!(plain.verdict, *expect_verdict, "{label} plain: {plain:?}");
        assert_eq!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), *expect_checked, "{label} plain: {plain:?}");
        if !expect_checked {
            assert!(
                plain.coverage_notes.iter().any(|n| n.contains("package relationships were malformed or not fully examined")),
                "{label} plain notes: {:?}",
                plain.coverage_notes
            );
        }

        let declares_utf8 = rels.contains(r#"encoding="UTF-8""#);
        let utf16_baselines = declares_utf8.then(|| {
            let variants = encode_variants(rels, 0);
            let le = make_report(variants[1].1.clone(), core_value);
            let be = make_report(variants[2].1.clone(), core_value);
            for (enc_label, rep) in [("UTF-16LE", &le), ("UTF-16BE", &be)] {
                let expected_verdict = if plain.verdict == Verdict::Fail { Verdict::Fail } else { Verdict::Incomplete };
                assert_eq!(rep.verdict, expected_verdict, "{label} ({enc_label}): {rep:?}");
                assert_eq!(rep.findings, plain.findings, "{label} ({enc_label}) findings mismatch");
                assert_eq!(rep.checks_run, plain.checks_run, "{label} ({enc_label}) checks_run mismatch");
                assert_eq!(rep.coverage_notes.len(), plain.coverage_notes.len() + 1, "{label} ({enc_label}) notes: {:?}", rep.coverage_notes);
                assert_utf16_utf8_disagreement_notes(label, "_rels/.rels", enc_label, &rep.coverage_notes, &plain.coverage_notes);
            }
            (le, be)
        });

        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(rels, bom_count) {
                let rep = make_report(bytes.clone(), core_value);
                let tag = format!("{label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" && !rels.starts_with('<') {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &|b| make_report(b, core_value));
                } else {
                    let expected = match (enc, &utf16_baselines) {
                        ("utf16le", Some((le, _))) => le,
                        ("utf16be", Some((_, be))) => be,
                        _ => &plain,
                    };
                    assert_reports_grade_identically(&tag, &rep, expected);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    // Three BOMs on _rels/.rels remain XML-MALFORMED with core-part selection withheld.
    for (enc, bytes) in encode_variants(&cases[0].1, 3) {
        let rep = make_report(bytes, "2026-12-02T15:04:05Z");
        assert!(has(&rep, "XML-MALFORMED"), "rels bom=3 ({enc}): {rep:?}");
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "rels bom=3 ({enc}): {rep:?}");
    }
}

#[test]
fn coreprop_timestamp_unprobed_values_emit_bounded_coverage_note() {
    let unprobed_created = r#"<dcterms:created xsi:type="dcterms:W3CDTF">not-a-timestamp</dcterms:created>"#;
    let unprobed_modified = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">not-a-timestamp</dcterms:modified>"#;

    // Both carriers together emit one combined, sibling-order-independent note naming both carriers.
    let fwd = validate(&doc_with_core_xml(&core_xml_with_elements(None, &format!("{unprobed_created}{unprobed_modified}"))));
    let rev = validate(&doc_with_core_xml(&core_xml_with_elements(None, &format!("{unprobed_modified}{unprobed_created}"))));
    let expected_both = "docProps/core.xml contains a dcterms:created value and a dcterms:modified value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for those values";
    for (label, rep) in [("created then modified", &fwd), ("modified then created", &rev)] {
        assert_eq!(rep.verdict, Verdict::Pass, "{label}: {rep:?}");
        assert!(rep.findings.is_empty(), "{label}: {:?}", rep.findings);
        assert!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {rep:?}");
        assert_eq!(rep.coverage_notes, vec![expected_both.to_string()], "{label}: {:?}", rep.coverage_notes);
    }

    // Custom core-properties target path is named in the unprobed note.
    let custom = validate(&doc_with_core_xml_at("custom/meta.xml", &core_xml_with_elements(None, unprobed_modified)));
    assert_eq!(custom.verdict, Verdict::Pass, "custom part: {custom:?}");
    assert!(custom.checks_run.contains(&"COREPROP-TIMESTAMP"), "custom part: {custom:?}");
    assert_eq!(
        custom.coverage_notes,
        vec![
            "custom/meta.xml contains a dcterms:modified value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for that value"
                .to_string()
        ]
    );

    // 15,000 repeated unprobed elements collapse into one counted note without exhausting note budget.
    let flood = validate(&doc_with_core_xml(&core_xml_with_elements(None, &unprobed_modified.repeat(15_000))));
    assert_eq!(flood.verdict, Verdict::Pass, "15000 unprobed: {flood:?}");
    assert!(flood.findings.is_empty(), "{:?}", flood.findings);
    assert!(flood.checks_run.contains(&"COREPROP-TIMESTAMP"), "{flood:?}");
    assert_eq!(
        flood.coverage_notes,
        vec![
            "docProps/core.xml contains 15000 dcterms:modified values outside the measured COREPROP-TIMESTAMP table; no finding was emitted for those values"
                .to_string()
        ]
    );

    // Unprobed values appearing after the 5,000-finding cap are still recorded alongside overflow.
    let overflow_plus_unprobed =
        format!("{}{unprobed_modified}", r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#.repeat(5_003));
    let over = validate(&doc_with_core_xml(&core_xml_with_elements(None, &overflow_plus_unprobed)));
    assert_eq!(over.verdict, Verdict::Fail, "{over:?}");
    assert_eq!(over.findings.iter().filter(|f| f.rule == "COREPROP-TIMESTAMP").count(), 5_000);
    assert!(over.coverage_notes.iter().any(|n| n.contains("more than 5000 COREPROP-TIMESTAMP findings")), "{:?}", over.coverage_notes);
    assert!(
        over.coverage_notes.iter().any(|n| {
            n == "docProps/core.xml contains a dcterms:modified value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for that value"
        }),
        "{:?}",
        over.coverage_notes
    );
}

#[test]
fn coreprop_timestamp_alternate_content_skipped_timestamps_are_recorded() {
    let wrap_mc = |inner: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">"#,
                "{inner}",
                r#"</cp:coreProperties>"#,
            ),
            inner = inner,
        )
    };

    // Timestamps wrapped under mc:AlternateContent (depth > 2) must not be silently skipped while
    // claiming COREPROP-TIMESTAMP completed.
    let alt_modified_both_branches = wrap_mc(concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></mc:Choice>"#,
        r#"<mc:Fallback><dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    ));
    let rep_mod = validate(&doc_with_core_xml(&alt_modified_both_branches));
    assert_eq!(rep_mod.verdict, Verdict::Incomplete, "mc:AlternateContent modified: {rep_mod:?}");
    assert!(!has(&rep_mod, "COREPROP-TIMESTAMP"), "{:?}", rep_mod.findings);
    assert!(!rep_mod.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_mod:?}");
    assert_abstain_note_count(
        "mc:AlternateContent 2x modified",
        &rep_mod,
        "docProps/core.xml",
        2,
        "dcterms:modified",
        "appears inside mc:AlternateContent",
    );

    // Self-closing timestamp inside mc:AlternateContent is also recorded (on_empty path).
    let alt_created_empty = wrap_mc(concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Fallback><dcterms:created xsi:type="dcterms:W3CDTF"/></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    ));
    let rep_cre = validate(&doc_with_core_xml(&alt_created_empty));
    assert_eq!(rep_cre.verdict, Verdict::Incomplete, "mc:AlternateContent empty created: {rep_cre:?}");
    assert!(!has(&rep_cre, "COREPROP-TIMESTAMP"), "{:?}", rep_cre.findings);
    assert!(!rep_cre.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_cre:?}");
    assert_abstain_note("mc:AlternateContent empty created", &rep_cre, "docProps/core.xml", "dcterms:created", "appears inside mc:AlternateContent");

    // Direct refused sibling plus mc:AlternateContent skipped created/modified retains the Fail
    // finding while recording both skipped timestamps and withholding check completion.
    let mixed = wrap_mc(concat!(
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#,
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created></mc:Choice>"#,
        r#"<mc:Fallback><dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    ));
    let rep_mixed = validate(&doc_with_core_xml(&mixed));
    assert_eq!(rep_mixed.verdict, Verdict::Fail, "mixed direct + mc:AlternateContent: {rep_mixed:?}");
    let f = assert_finding(&rep_mixed, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
    assert!(!rep_mixed.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_mixed:?}");
    assert_abstain_note("mixed created", &rep_mixed, "docProps/core.xml", "dcterms:created", "appears inside mc:AlternateContent");
    assert_abstain_note("mixed modified", &rep_mixed, "docProps/core.xml", "dcterms:modified", "appears inside mc:AlternateContent");

    // Out-of-scope untyped dcterms:modified inside mc:AlternateContent stays ignored for COREPROP-TIMESTAMP.
    let untyped_in_alt = wrap_mc(concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><dcterms:modified>garbage</dcterms:modified></mc:Choice>"#,
        r#"</mc:AlternateContent>"#,
    ));
    let rep_untyped = validate(&doc_with_core_xml(&untyped_in_alt));
    assert_eq!(rep_untyped.verdict, Verdict::Pass, "untyped in mc:AlternateContent: {rep_untyped:?}");
    assert!(rep_untyped.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_untyped:?}");
    assert!(
        !rep_untyped.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP")),
        "untyped in mc:AlternateContent should not emit COREPROP-TIMESTAMP note: {:?}",
        rep_untyped.coverage_notes
    );

    // Character-reference xsi:type and custom prefixes inside nested mc:AlternateContent are recorded.
    let charref_nested_alt = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<p:coreProperties xmlns:p="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:x="http://www.w3.org/2001/XMLSchema-instance" "#,
        r#"xmlns:m="http://schemas.openxmlformats.org/markup-compatibility/2006">"#,
        r#"<m:AlternateContent><m:Choice Requires="w14"><m:AlternateContent><m:Fallback>"#,
        r#"<modified xmlns="http://purl.org/dc/terms/" x:type="&#x57;3CDTF">garbage</modified>"#,
        r#"</m:Fallback></m:AlternateContent></m:Choice></m:AlternateContent>"#,
        r#"</p:coreProperties>"#,
    );
    let rep_nested = validate(&doc_with_core_xml(charref_nested_alt));
    assert_eq!(rep_nested.verdict, Verdict::Incomplete, "nested charref mc:AlternateContent: {rep_nested:?}");
    assert!(!has(&rep_nested, "COREPROP-TIMESTAMP"), "{:?}", rep_nested.findings);
    assert!(!rep_nested.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_nested:?}");
    assert_abstain_note(
        "nested charref in mc:AlternateContent",
        &rep_nested,
        "docProps/core.xml",
        "dcterms:modified",
        "appears inside mc:AlternateContent",
    );

    // Combined direct unprobed created + mc:AlternateContent skipped modified records both notes
    // while marking Incomplete and withholding COREPROP-TIMESTAMP from checks_run.
    let unprobed_plus_alt = wrap_mc(concat!(
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">not-a-timestamp</dcterms:created>"#,
        r#"<mc:AlternateContent><mc:Choice Requires="w14"><dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified></mc:Choice></mc:AlternateContent>"#,
    ));
    let rep_combo = validate(&doc_with_core_xml(&unprobed_plus_alt));
    assert_eq!(rep_combo.verdict, Verdict::Incomplete, "unprobed + alt: {rep_combo:?}");
    assert!(!rep_combo.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_combo:?}");
    assert_abstain_note("combo alt modified", &rep_combo, "docProps/core.xml", "dcterms:modified", "appears inside mc:AlternateContent");
    assert!(
        rep_combo.coverage_notes.iter().any(|n| {
            n == "docProps/core.xml contains a dcterms:created value outside the measured COREPROP-TIMESTAMP table; no finding was emitted for that value"
        }),
        "combo unprobed created: {:?}",
        rep_combo.coverage_notes
    );

    // Under note-budget pressure (9,999 early notes), mc:AlternateContent skipped timestamp
    // survives by folding into the exhaustion marker via CorepropAbstainNotes.
    let plain_body = r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#;
    let pressured = validate_bytes(&build_early_encoding_zip(9_999, &alt_created_empty, plain_body));
    assert_eq!(pressured.verdict, Verdict::Incomplete, "pressured mc:AlternateContent");
    assert!(!pressured.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(pressured.coverage_notes.len(), 10_000);
    assert_abstain_note("pressured mc:AlternateContent", &pressured, "docProps/core.xml", "dcterms:created", "appears inside mc:AlternateContent");
}

#[test]
fn coreprop_timestamp_alternate_content_respects_direct_child_scope() {
    let wrap_mc_dc = |inner: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">"#,
                "{inner}",
                r#"</cp:coreProperties>"#,
            ),
            inner = inner,
        )
    };
    let assert_out_of_scope_pass = |label: &str, inner: &str| {
        let rep = validate(&doc_with_core_xml(&wrap_mc_dc(inner)));
        assert_eq!(rep.verdict, Verdict::Pass, "{label}: {rep:?}");
        assert!(rep.findings.is_empty(), "{label}: {:?}", rep.findings);
        assert!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {rep:?}");
        assert!(
            !rep.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP")),
            "{label} should not emit COREPROP-TIMESTAMP note: {:?}",
            rep.coverage_notes
        );
    };

    // Negative controls: ordinary (non-MC) ancestor separates the candidate from cp:coreProperties,
    // so selecting the MC branch would still not yield a direct child of cp:coreProperties.
    assert_out_of_scope_pass(
        "Fallback-inside-description (empty created)",
        r#"<dc:description><mc:AlternateContent><mc:Fallback><dcterms:created xsi:type="dcterms:W3CDTF"/></mc:Fallback></mc:AlternateContent></dc:description>"#,
    );
    assert_out_of_scope_pass(
        "Fallback-inside-description (paired modified)",
        r#"<dc:description><mc:AlternateContent><mc:Fallback><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></mc:Fallback></mc:AlternateContent></dc:description>"#,
    );
    assert_out_of_scope_pass(
        "description-inside-Fallback (empty created)",
        r#"<mc:AlternateContent><mc:Fallback><dc:description><dcterms:created xsi:type="dcterms:W3CDTF"/></dc:description></mc:Fallback></mc:AlternateContent>"#,
    );
    assert_out_of_scope_pass(
        "description-inside-Fallback (paired modified)",
        r#"<mc:AlternateContent><mc:Fallback><dc:description><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></dc:description></mc:Fallback></mc:AlternateContent>"#,
    );
    // MC-wrappers-removed control restores Pass with no coverage notes at all.
    for (label, inner) in [
        ("MC wrappers removed (empty created)", r#"<dc:description><dcterms:created xsi:type="dcterms:W3CDTF"/></dc:description>"#),
        (
            "MC wrappers removed (paired modified)",
            r#"<dc:description><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></dc:description>"#,
        ),
    ] {
        let rep = validate(&doc_with_core_xml(&wrap_mc_dc(inner)));
        assert_eq!(rep.verdict, Verdict::Pass, "{label}: {rep:?}");
        assert!(rep.findings.is_empty(), "{label}: {:?}", rep.findings);
        assert!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {rep:?}");
        assert!(rep.coverage_notes.is_empty(), "{label}: {:?}", rep.coverage_notes);
    }

    // Ordinary ancestor sandwiched between outer and inner MC blocks, stray mc:Fallback outside
    // mc:AlternateContent, and foreign-namespace Fallback inside mc:Fallback stay out of scope.
    assert_out_of_scope_pass(
        "description between nested mc:AlternateContent",
        concat!(
            r#"<mc:AlternateContent><mc:Choice Requires="w14"><dc:description>"#,
            r#"<mc:AlternateContent><mc:Fallback><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></mc:Fallback></mc:AlternateContent>"#,
            r#"</dc:description></mc:Choice></mc:AlternateContent>"#,
        ),
    );
    assert_out_of_scope_pass(
        "stray mc:Fallback outside mc:AlternateContent",
        r#"<mc:Fallback><mc:AlternateContent><mc:Fallback><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></mc:Fallback></mc:AlternateContent></mc:Fallback>"#,
    );
    assert_out_of_scope_pass(
        "foreign-namespace Fallback inside mc:Fallback",
        r#"<mc:AlternateContent><mc:Fallback><x:Fallback xmlns:x="urn:not-mc"><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></x:Fallback></mc:Fallback></mc:AlternateContent>"#,
    );
    assert_out_of_scope_pass(
        "non-wrapper MC-namespace element inside mc:Fallback",
        r#"<mc:AlternateContent><mc:Fallback><mc:Unknown><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></mc:Unknown></mc:Fallback></mc:AlternateContent>"#,
    );

    // Closing an ordinary ancestor restores direct-branch tracking for subsequent siblings
    // (both inside the same mc:Fallback and in a following mc:AlternateContent).
    for (label, inner) in [
        (
            "sibling after description inside same Fallback",
            concat!(
                r#"<mc:AlternateContent><mc:Fallback>"#,
                r#"<dc:description><dcterms:created xsi:type="dcterms:W3CDTF"/></dc:description>"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
                r#"</mc:Fallback></mc:AlternateContent>"#,
            ),
        ),
        (
            "direct AlternateContent following description-wrapped AlternateContent",
            concat!(
                r#"<dc:description><mc:AlternateContent><mc:Fallback><dcterms:created xsi:type="dcterms:W3CDTF"/></mc:Fallback></mc:AlternateContent></dc:description>"#,
                r#"<mc:AlternateContent><mc:Fallback><dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified></mc:Fallback></mc:AlternateContent>"#,
            ),
        ),
        (
            "candidate nested inside another candidate inside Fallback",
            concat!(
                r#"<mc:AlternateContent><mc:Fallback>"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF"><dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created></dcterms:modified>"#,
                r#"</mc:Fallback></mc:AlternateContent>"#,
            ),
        ),
    ] {
        let rep = validate(&doc_with_core_xml(&wrap_mc_dc(inner)));
        assert_eq!(rep.verdict, Verdict::Incomplete, "{label}: {rep:?}");
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {rep:?}");
        assert_abstain_note(label, &rep, "docProps/core.xml", "dcterms:modified", "appears inside mc:AlternateContent");
        assert!(
            !rep.coverage_notes.iter().any(|n| n.contains("dcterms:created")),
            "{label} must not record nested dcterms:created abstain: {:?}",
            rep.coverage_notes
        );
    }

    // Nested MC wrappers alone (with no ordinary ancestor) still abstain on both empty and paired candidates.
    let nested_mc_empty = concat!(
        r#"<mc:AlternateContent><mc:Choice Requires="w14">"#,
        r#"<mc:AlternateContent><mc:Fallback><dcterms:created xsi:type="dcterms:W3CDTF"/></mc:Fallback></mc:AlternateContent>"#,
        r#"</mc:Choice></mc:AlternateContent>"#,
    );
    let rep_nested_mc = validate(&doc_with_core_xml(&wrap_mc_dc(nested_mc_empty)));
    assert_eq!(rep_nested_mc.verdict, Verdict::Incomplete, "nested MC empty created: {rep_nested_mc:?}");
    assert!(!rep_nested_mc.checks_run.contains(&"COREPROP-TIMESTAMP"), "{rep_nested_mc:?}");
    assert_abstain_note("nested MC empty created", &rep_nested_mc, "docProps/core.xml", "dcterms:created", "appears inside mc:AlternateContent");
}

fn coreprop_encode_variants(xml: &str, bom_count: usize) -> [(&'static str, Vec<u8>); 3] {
    let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(xml.bytes()).collect();
    let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
    [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
}

fn coreprop_validate_raw_core(raw_core: Vec<u8>) -> Report {
    let mut d = Doc::minimal();
    d.add_with_override("docProps/core.xml", CT_CORE_PROPS, raw_core);
    let root_rels = rels_xml(&format!(
        concat!(
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    ));
    d.set("_rels/.rels", root_rels);
    validate(&d)
}

fn coreprop_bare_body(modified: &str) -> String {
    format!(
        concat!(
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{modified}</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        modified = modified
    )
}

fn assert_bomless_non_at_zero_fallback(tag: &str, raw_bytes: &[u8], rep: &Report, run: &dyn Fn(Vec<u8>) -> Report) {
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    assert_eq!(rep.verdict, Verdict::Fail, "{tag}: non-at-0 fallback must fail safely: {rep:?}");
    assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}: non-at-0 fallback must withhold check: {rep:?}");
    let utf8_bom1 = run([UTF8_BOM, raw_bytes].concat());
    let utf8_bom2 = run([UTF8_BOM, UTF8_BOM, raw_bytes].concat());
    assert_reports_grade_identically(&format!("{tag} vs raw utf8-bom1"), rep, &utf8_bom1);
    assert_reports_grade_identically(&format!("{tag} vs raw utf8-bom2"), rep, &utf8_bom2);
    assert_eq!(rep.checks_run, utf8_bom1.checks_run, "{tag} checks_run vs raw utf8-bom1");
    assert_eq!(rep.checks_run, utf8_bom2.checks_run, "{tag} checks_run vs raw utf8-bom2");
}

#[test]
fn coreprop_xml_model_pi_agrees_across_bom_multiplicity_and_budget_boundary() {
    // xml-model PI (direct, LF, CRLF; single and double quotes) must not be mistaken for an XML
    // declaration in BOM-less UTF-8; direct at-0 forms agree across all 9 encoding x BOM variants,
    // while leading-whitespace forms agree across UTF-8 (0/1/2) and BOM-bearing UTF-16 (1/2) and
    // take the UTF-8 fallback at bom=0 UTF-16 under the scope cut.
    let pi_single = "<?xml-model href='a.rng' encoding='windows-1252'?>";
    let pi_double = r#"<?xml-model href="a.rng" encoding="windows-1252"?>"#;
    for (label, prefix, modified, expect_verdict) in [
        ("LF single-quote PI refused", format!("\n{pi_single}"), "garbage", Verdict::Fail),
        ("LF single-quote PI clean", format!("\n{pi_single}"), "2026-12-02T15:04:05Z", Verdict::Pass),
        ("CRLF single-quote PI refused", format!("\r\n{pi_single}"), "garbage", Verdict::Fail),
        ("LF double-quote PI refused", format!("\n{pi_double}"), "garbage", Verdict::Fail),
        ("CRLF double-quote PI refused", format!("\r\n{pi_double}"), "garbage", Verdict::Fail),
        ("CRLF double-quote PI clean", format!("\r\n{pi_double}"), "2026-12-02T15:04:05Z", Verdict::Pass),
        ("direct single-quote PI refused", pi_single.to_string(), "garbage", Verdict::Fail),
        ("direct double-quote PI refused", pi_double.to_string(), "garbage", Verdict::Fail),
    ] {
        let xml = format!("{prefix}{}", coreprop_bare_body(modified));
        let plain = coreprop_validate_raw_core(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, expect_verdict, "{label} plain: {plain:?}");
        assert!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} plain: {plain:?}");
        assert!(plain.coverage_notes.is_empty(), "{label} plain notes: {:?}", plain.coverage_notes);
        assert_eq!(plain.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), expect_verdict == Verdict::Fail, "{label} plain: {plain:?}");

        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&xml, bom_count) {
                let rep = coreprop_validate_raw_core(bytes.clone());
                let tag = format!("{label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" && !xml.starts_with('<') {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &coreprop_validate_raw_core);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    // 2. Reviewer's exact namespace-budget boundary is tested separately below.
}

#[test]
fn coreprop_xml_model_pi_budget_boundary_agrees_across_bom_multiplicity() {
    // Reviewer's exact namespace-budget boundary with CRLF, double-quoted xml-model PI, bare
    // DOCTYPE, and 33 attributes bound to a 752-byte URI plus xsi:type (counted length 1,554 bytes ->
    // 24,864 budget vs 24,857 work; +1 URI byte -> 24,880 budget vs 24,890 work).
    let boundary_pi_xml = |uri_len: usize| {
        let uri_tail = "a".repeat(uri_len - "urn:".len());
        let attrs = r#"<p x:a=""/>"#.repeat(33);
        let pad = " ".repeat(60);
        format!(
            concat!(
                "\r\n",
                r#"<?xml-model href="a.rng" encoding="windows-1252"?>"#,
                "<!DOCTYPE cp:coreProperties>",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:x="urn:{uri_tail}" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                "{attrs}{pad}",
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            uri_tail = uri_tail,
            attrs = attrs,
            pad = pad,
        )
    };
    let within_budget = boundary_pi_xml(752);
    let over_budget = boundary_pi_xml(753);
    assert_eq!(within_budget.len(), 1_554);
    assert_eq!(over_budget.len(), 1_555);
    for (label, xml, expect_verdict, expect_checked, expect_ns_note) in [
        ("PI budget boundary within (752B URI, 24857/24864)", &within_budget, Verdict::Fail, true, false),
        ("PI budget boundary exhausted (753B URI, 24890/24880)", &over_budget, Verdict::Incomplete, false, true),
    ] {
        // Check 1-BOM UTF-8 first as well as plain (0-BOM UTF-8), BOM-bearing UTF-16 (1/2), and
        // BOM-less UTF-16 fallback (0, leading CRLF accepted limitation under the scope cut).
        let bom1 = coreprop_validate_raw_core(coreprop_encode_variants(xml, 1)[0].1.clone());
        assert_eq!(bom1.verdict, expect_verdict, "{label} bom1: {bom1:?}");
        assert_eq!(bom1.checks_run.contains(&"COREPROP-TIMESTAMP"), expect_checked, "{label} bom1: {bom1:?}");
        assert!(has(&bom1, "XML-DOCTYPE"), "{label} bom1 should keep DOCTYPE finding: {bom1:?}");
        assert_eq!(bom1.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), expect_checked, "{label} bom1: {bom1:?}");
        assert_eq!(
            bom1.coverage_notes.iter().any(|n| n.contains("exceeded the XML namespace budget")),
            expect_ns_note,
            "{label} bom1 notes: {:?}",
            bom1.coverage_notes
        );

        let plain = coreprop_validate_raw_core(xml.as_bytes().to_vec());
        assert_reports_grade_identically(&format!("{label} (utf8, bom=0 vs bom=1)"), &plain, &bom1);
        assert_eq!(plain.checks_run, bom1.checks_run, "{label} plain checks_run mismatch");

        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(xml, bom_count) {
                let rep = coreprop_validate_raw_core(bytes.clone());
                let tag = format!("{label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &coreprop_validate_raw_core);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }
}

#[test]
fn coreprop_rels_xml_model_pi_before_entity_doctype_preserves_selection() {
    let make_rels_report = |raw_rels: Vec<u8>, modified: &str| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified(modified));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let pi_single = "<?xml-model href='a.rng' encoding='windows-1252'?>";
    let pi_double = r#"<?xml-model href="a.rng" encoding="windows-1252"?>"#;
    let core_rel = format!(r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#);
    for (label, pi_prefix, modified, expect_ts_finding) in [
        ("rels LF single-quote PI refused core", format!("\n{pi_single}"), "garbage", true),
        ("rels CRLF double-quote PI refused core", format!("\r\n{pi_double}"), "garbage", true),
        ("rels direct single-quote PI clean core", pi_single.to_string(), "2026-12-02T15:04:05Z", false),
    ] {
        let rels = format!(
            concat!(
                r#"{pi_prefix}<!DOCTYPE Relationships [<!ENTITY core '{core_rel}'>]>"#,
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"&core;</Relationships>"#,
            ),
            pi_prefix = pi_prefix,
            core_rel = core_rel,
        );
        let plain = make_rels_report(rels.as_bytes().to_vec(), modified);
        assert!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} plain: {plain:?}");
        assert_eq!(plain.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), expect_ts_finding, "{label} plain: {plain:?}");
        assert!(plain.coverage_notes.is_empty(), "{label} plain notes: {:?}", plain.coverage_notes);

        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&rels, bom_count) {
                let rep = make_rels_report(bytes.clone(), modified);
                let tag = format!("{label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" && !rels.starts_with('<') {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &|b| make_rels_report(b, modified));
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }
}

#[test]
fn coreprop_declaration_scan_bound_agrees_across_bom_multiplicity() {
    // 1M-space real XML declaration exceeds DECLARATION_SCAN_BOUND consistently across all 9 variants,
    // while a declaration terminating at the exact 1 MiB bound still decodes and walks across all 9.
    let over_bound_decl = format!("<?xml version='1.0' {}?>{}", " ".repeat(1 << 20), coreprop_bare_body("garbage"));
    let plain_over = coreprop_validate_raw_core(over_bound_decl.as_bytes().to_vec());
    assert_eq!(plain_over.verdict, Verdict::Incomplete, "1M-space decl plain: {plain_over:?}");
    assert!(plain_over.findings.is_empty(), "1M-space decl plain findings: {:?}", plain_over.findings);
    assert!(!plain_over.checks_run.contains(&"COREPROP-TIMESTAMP"), "1M-space decl plain: {plain_over:?}");
    assert!(
        plain_over.coverage_notes.iter().any(|n| n.contains("docProps/core.xml") && n.contains("scan bound")),
        "1M-space decl plain notes: {:?}",
        plain_over.coverage_notes
    );
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(&over_bound_decl, bom_count) {
            let rep = coreprop_validate_raw_core(bytes);
            let tag = format!("1M-space decl ({enc}, bom={bom_count})");
            assert_reports_grade_identically(&tag, &rep, &plain_over);
            assert_eq!(rep.checks_run, plain_over.checks_run, "{tag} checks_run mismatch");
        }
    }

    // Exact bound control: 20 ("<?xml version='1.0' ") + 1,048,554 spaces + 2 ("?>") == 1,048,576 bytes.
    let exact_bound_decl = format!("<?xml version='1.0' {}?>{}", " ".repeat((1 << 20) - 22), coreprop_bare_body("garbage"));
    let plain_exact = coreprop_validate_raw_core(exact_bound_decl.as_bytes().to_vec());
    assert_eq!(plain_exact.verdict, Verdict::Fail, "exact-bound decl plain: {plain_exact:?}");
    assert!(plain_exact.checks_run.contains(&"COREPROP-TIMESTAMP"), "exact-bound decl plain: {plain_exact:?}");
    assert!(has(&plain_exact, "COREPROP-TIMESTAMP"), "exact-bound decl plain: {plain_exact:?}");
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(&exact_bound_decl, bom_count) {
            let rep = coreprop_validate_raw_core(bytes);
            let tag = format!("exact-bound decl ({enc}, bom={bom_count})");
            assert_reports_grade_identically(&tag, &rep, &plain_exact);
            assert_eq!(rep.checks_run, plain_exact.checks_run, "{tag} checks_run mismatch");
        }
    }

    // Three BOMs leave a 3rd U+FEFF before `<?xml`, so all three encodings report XML-MALFORMED identically.
    let bom3 = coreprop_encode_variants(&over_bound_decl, 3);
    let first_bom3 = coreprop_validate_raw_core(bom3[0].1.clone());
    assert!(has(&first_bom3, "XML-MALFORMED"), "1M-space decl bom=3: {first_bom3:?}");
    assert!(!first_bom3.checks_run.contains(&"COREPROP-TIMESTAMP"), "1M-space decl bom=3: {first_bom3:?}");
    for (enc, bytes) in bom3.into_iter().skip(1) {
        let rep = coreprop_validate_raw_core(bytes);
        let tag = format!("1M-space decl ({enc}, bom=3)");
        assert_reports_grade_identically(&tag, &rep, &first_bom3);
        assert_eq!(rep.checks_run, first_bom3.checks_run, "{tag} checks_run mismatch");
    }
}

#[test]
fn coreprop_comment_with_xml_decl_lookalike_agrees_across_bom_multiplicity() {
    // Long comment containing `<?xml` (over 1 MiB) and comment containing an unsupported-encoding
    // declaration lookalike never trigger declaration recognition or the declaration scan bound.
    let long_comment_xml = format!("<!-- <?xml {} -->{}", " ".repeat(1 << 20), coreprop_bare_body("garbage"));
    let comment_enc_xml = format!(r#"<!-- <?xml version="1.0" encoding="windows-1252"?> -->{}"#, coreprop_bare_body("garbage"));
    for (label, xml) in [("long comment with <?xml", &long_comment_xml), ("comment with encoding decl", &comment_enc_xml)] {
        let plain = coreprop_validate_raw_core(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, Verdict::Fail, "{label} plain: {plain:?}");
        assert!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} plain: {plain:?}");
        assert!(has(&plain, "COREPROP-TIMESTAMP"), "{label} plain: {plain:?}");
        assert!(plain.coverage_notes.is_empty(), "{label} plain notes: {:?}", plain.coverage_notes);
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(xml, bom_count) {
                let rep = coreprop_validate_raw_core(bytes);
                let tag = format!("{label} ({enc}, bom={bom_count})");
                assert_reports_grade_identically(&tag, &rep, &plain);
                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }
}

#[test]
fn coreprop_real_xml_decl_encoding_agrees_across_bom_multiplicity() {
    // Real unsupported-encoding XML declaration at start skips decoding identically across all 9 variants.
    let real_unsupported = format!(r#"<?xml version="1.0" encoding="windows-1252"?>{}"#, coreprop_bare_body("garbage"));
    let plain_unsupported = coreprop_validate_raw_core(real_unsupported.as_bytes().to_vec());
    assert_eq!(plain_unsupported.verdict, Verdict::Incomplete, "real unsupported plain: {plain_unsupported:?}");
    assert!(plain_unsupported.findings.is_empty(), "real unsupported plain: {plain_unsupported:?}");
    assert!(!plain_unsupported.checks_run.contains(&"COREPROP-TIMESTAMP"), "real unsupported plain: {plain_unsupported:?}");
    assert!(
        plain_unsupported.coverage_notes.iter().any(|n| n.contains("docProps/core.xml") && n.contains("windows-1252")),
        "real unsupported plain notes: {:?}",
        plain_unsupported.coverage_notes
    );
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(&real_unsupported, bom_count) {
            let rep = coreprop_validate_raw_core(bytes);
            let tag = format!("real unsupported decl ({enc}, bom={bom_count})");
            assert_reports_grade_identically(&tag, &rep, &plain_unsupported);
            assert_eq!(rep.checks_run, plain_unsupported.checks_run, "{tag} checks_run mismatch");
        }
    }

    // Leading whitespace before an XML declaration with unsupported encoding is misplaced markup
    // (not a declaration at start), producing XML-MALFORMED identically across UTF-8 (0/1/2) and
    // BOM-bearing UTF-16 (1/2), while BOM-less UTF-16 (0) takes the UTF-8 fallback under the cut.
    let misplaced_unsupported = format!("\n{real_unsupported}");
    let plain_misplaced = coreprop_validate_raw_core(misplaced_unsupported.as_bytes().to_vec());
    assert_eq!(plain_misplaced.verdict, Verdict::Fail, "misplaced unsupported decl plain: {plain_misplaced:?}");
    assert!(has(&plain_misplaced, "XML-MALFORMED"), "misplaced unsupported decl plain: {plain_misplaced:?}");
    assert!(!plain_misplaced.checks_run.contains(&"COREPROP-TIMESTAMP"), "misplaced unsupported decl plain: {plain_misplaced:?}");
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(&misplaced_unsupported, bom_count) {
            let rep = coreprop_validate_raw_core(bytes.clone());
            let tag = format!("misplaced unsupported decl ({enc}, bom={bom_count})");
            if bom_count == 0 && enc != "utf8" {
                assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &coreprop_validate_raw_core);
            } else {
                assert_reports_grade_identically(&tag, &rep, &plain_misplaced);
                assert_eq!(rep.checks_run, plain_misplaced.checks_run, "{tag} checks_run mismatch");
            }
        }
    }

    // A conflicting declaration adds a coverage note only to UTF-8. The timestamp is still
    // checked in all nine variants and the report agrees within each encoding family.
    let utf16_decl = format!(r#"<?xml version="1.0" encoding="UTF-16"?>{}"#, coreprop_bare_body("garbage"));
    let plain_utf16_decl = coreprop_validate_raw_core(utf16_decl.as_bytes().to_vec());
    assert_eq!(plain_utf16_decl.verdict, Verdict::Fail, "utf16-decl plain: {plain_utf16_decl:?}");
    assert!(has(&plain_utf16_decl, "COREPROP-TIMESTAMP"), "utf16-decl plain: {plain_utf16_decl:?}");
    assert_eq!(plain_utf16_decl.coverage_notes.len(), 1, "{plain_utf16_decl:?}");
    assert!(plain_utf16_decl.coverage_notes[0].contains("docProps/core.xml") && plain_utf16_decl.coverage_notes[0].contains("UTF-16"));
    let utf16_baseline = coreprop_validate_raw_core(coreprop_encode_variants(&utf16_decl, 0)[1].1.clone());
    assert!(utf16_baseline.coverage_notes.is_empty(), "{utf16_baseline:?}");
    assert_eq!(plain_utf16_decl.findings, utf16_baseline.findings);
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(&utf16_decl, bom_count) {
            let rep = coreprop_validate_raw_core(bytes);
            let tag = format!("utf16-decl ({enc}, bom={bom_count})");
            let expected = if enc == "utf8" { &plain_utf16_decl } else { &utf16_baseline };
            assert_reports_grade_identically(&tag, &rep, expected);
            assert_eq!(rep.checks_run, plain_utf16_decl.checks_run, "{tag} checks_run mismatch");
        }
    }
}

fn assert_no_markup_part_exception(
    part_label: &str,
    part_name: &str,
    label: &str,
    text: &str,
    is_ws: bool,
    utf8_decodable: bool,
    run: &dyn Fn(Vec<u8>) -> Report,
) {
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let plain = run(text.as_bytes().to_vec());
    assert_eq!(plain.verdict, Verdict::Fail, "{part_label} {label} plain: {plain:?}");
    assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"), "{part_label} {label} plain: {plain:?}");
    assert!(!has(&plain, "XML-INVALID-CHAR"), "{part_label} {label} plain must not emit XML-INVALID-CHAR: {plain:?}");
    let malformed = assert_finding(&plain, "XML-MALFORMED", Some(part_name));
    let expected_msg = if is_ws { "has no document element" } else { "text before the document element" };
    assert!(malformed.message.contains(expected_msg), "{part_label} {label} plain: {}", malformed.message);

    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(text, bom_count) {
            let rep = run(bytes.clone());
            let tag = format!("no-markup {part_label} {label} ({enc}, bom={bom_count})");
            assert_eq!(rep.verdict, Verdict::Fail, "{tag}: {rep:?}");
            assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}: {rep:?}");

            if bom_count == 0 && enc != "utf8" {
                let utf8_bom1 = run([UTF8_BOM, &bytes].concat());
                let utf8_bom2 = run([UTF8_BOM, UTF8_BOM, &bytes].concat());
                assert_reports_grade_identically(&format!("{tag} vs utf8-bom1"), &rep, &utf8_bom1);
                assert_reports_grade_identically(&format!("{tag} vs utf8-bom2"), &rep, &utf8_bom2);
                assert_eq!(rep.coverage_notes, utf8_bom1.coverage_notes, "{tag} notes vs utf8-bom1");
                assert_eq!(rep.checks_run, utf8_bom1.checks_run, "{tag} checks_run vs utf8-bom1");
                assert_eq!(rep.checks_run, utf8_bom2.checks_run, "{tag} checks_run vs utf8-bom2");
                assert_no_markup_fallback_details(&tag, part_name, text, enc, utf8_decodable, &rep, &plain);
            } else {
                assert_reports_grade_identically(&tag, &rep, &plain);
                assert_eq!(rep.coverage_notes, plain.coverage_notes, "{tag} notes mismatch");
                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }
}

fn assert_no_markup_fallback_details(tag: &str, part_name: &str, text: &str, enc: &str, utf8_decodable: bool, rep: &Report, plain: &Report) {
    if utf8_decodable {
        let invalid = assert_finding(rep, "XML-INVALID-CHAR", Some(part_name));
        assert_eq!(invalid.severity, Severity::Corrupt, "{tag}: {invalid:?}");
        let expected_char = if text == "\u{2003}" { "U+0003" } else { "U+0000" };
        assert!(invalid.message.contains(expected_char), "{tag}: {}", invalid.message);
        let m = assert_finding(rep, "XML-MALFORMED", Some(part_name));
        assert!(m.message.contains("text before the document element"), "{tag}: {}", m.message);
        assert_eq!(rep.coverage_notes, plain.coverage_notes, "{tag} notes vs plain");
        assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run vs plain");
    } else {
        let m = assert_finding(rep, "XML-MALFORMED", Some(part_name));
        let expected_idx = if enc == "utf16le" { "index 0" } else { "index 1" };
        assert!(m.message.contains("invalid UTF-8") && m.message.ends_with(expected_idx), "{tag}: {}", m.message);
        if part_name == "docProps/core.xml" {
            assert!(rep.coverage_notes.iter().any(|n| n.contains("could not be decoded")), "{tag} notes: {:?}", rep.coverage_notes);
            assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run vs plain");
        } else {
            assert!(rep.coverage_notes.iter().any(|n| n.contains("declarations could not be read")), "{tag} notes: {:?}", rep.coverage_notes);
        }
    }
}

/// Named residual exception (PR #11849 — THE SCOPE CUT, R2 & R3; two-view condition):
///
/// Under the scope cut, BOM-less UTF-16 inference fires only when markup begins at byte 0 in an
/// aligned UTF-16 view (`3C 00` LE / `00 3C` BE); every other BOM-less part (whose bytes do not
/// already carry a recognized BOM signature `EF BB BF`, `FF FE`, or `FE FF`) takes the UTF-8
/// fallback by construction. This named exception's zero-work condition covers parts with an
/// absence of both XML delimiters (`<` and `&`) in **both views** — the decoded logical text AND
/// the raw UTF-16 byte view — and no leading recognized BOM signature (whitespace-only such as
/// `"\n"`, plain ASCII text such as `"a"`, literal NUL `"\0"`, BMP text such as lone `U+4141`, or
/// non-ASCII text such as lone `U+00A0` / `U+2003`). Parts whose raw UTF-16 bytes introduce `<` or
/// `&` (such as lone `U+413C` giving raw `<A` / `A<` with 1/2 OPC ticks and namespace limit 32, or
/// lone `U+2600` giving raw `\0&` / `&\0` with 2/1 OPC ticks) belong to F5's class, NOT this
/// exception.
///
/// Consequently, across the 9-variant encoding x BOM matrix (and 3-BOM controls) for a two-view
/// no-markup part not carrying a recognized BOM signature, **when placed in the selected
/// `docProps/core.xml` or package-level `_rels/.rels` in a supported Transitional package context
/// where `check_xml` is reached and all variants fit outer byte limits**:
/// - **BOM-less UTF-16LE and UTF-16BE (`bom=0`)** take the UTF-8 fallback and match prepending 1
///   or 2 UTF-8 BOMs to those raw fallback bytes identically (findings, coverage notes, full
///   `checks_run`, verdict). The exact raw-fallback diagnostic depends on the raw bytes (for
///   example, ASCII bytes carry NUL `U+0000` -> `XML-INVALID-CHAR` + `XML-MALFORMED`, `U+2003`
///   carries `U+0003`, `U+4141` decodes as `"AA"` without `XML-INVALID-CHAR`, and lone `U+00A0`
///   fails UTF-8 decoding at index 0/1 with the decode-loss coverage note).
/// - **UTF-8 (`bom=0/1/2`) and BOM-bearing UTF-16LE/BE (`bom=1/2`)** emit `XML-MALFORMED`
///   (`"the part has no document element"` for whitespace-only, `"text before the document
///   element"` for non-whitespace), plus `XML-INVALID-CHAR` when the decoded text itself contains
///   an illegal XML 1.0 character such as literal `U+0000`.
/// - **Scoped verdict/withholding vs universal zero-work:** `verdict == Fail` and withholding
///   `COREPROP-TIMESTAMP` hold for the selected core and package-level `_rels/.rels` when
///   `check_xml` is reached in the supported package context (see `coreprop_r10_m1_*` for Strict
///   profile preemption and `coreprop_r10_m2_*` for unreferenced `extra.xml` / `document.xml.rels`
///   scoping). All five derived counters (`scan_part` events, `parse_opc_children` guard ticks,
///   `opc_namespace_work_limit`, `expand_content_entities`, and `parse_coreprops_timestamps`) stay
///   reconciled by construction to 0 for any decoded/scanned part satisfying the two-view
///   condition (pinned in `scan` and `package` unit tests).
///
/// Raw UTF-16 bytes that already carry a recognized BOM signature (such as BE `"\u{EFBB}\u{BFA0}"`,
/// BE `"\u{EFBB}\u{BF20}"`, or lone `U+FFFE`) are handled by signature-first selection and are
/// enumerated separately as illustrative signature-preemption residuals.
#[test]
fn coreprop_no_markup_part_named_residual_exception_across_bom_multiplicity() {
    let make_rels_report = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let long_ws = " \r".repeat(37);
    let cases: &[(&str, &str, bool, bool)] = &[
        ("LF", "\n", true, true),
        ("CR", "\r", true, true),
        ("TAB", "\t", true, true),
        ("SP", " ", true, true),
        ("mixed CRLF+TAB+SP", "\r\n\t ", true, true),
        ("mixed SP+TAB+CR+LF", " \t\r\n", true, true),
        ("74-char alternating SP+CR", long_ws.as_str(), true, true),
        ("ASCII text 'a'", "a", false, true),
        ("lone U+2003 (EM SPACE)", "\u{2003}", false, true),
        ("lone U+00A0 (NBSP)", "\u{00A0}", false, false),
    ];

    for &(label, text, is_ws, utf8_decodable) in cases {
        for (part_label, part_name, run) in [
            ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", &make_rels_report as &dyn Fn(Vec<u8>) -> Report),
        ] {
            assert_no_markup_part_exception(part_label, part_name, label, text, is_ws, utf8_decodable, run);

            // Three BOMs agree identically across all three encodings on verdict, findings, notes,
            // and full checks_run.
            let bom3 = coreprop_encode_variants(text, 3);
            let first = run(bom3[0].1.clone());
            assert_eq!(first.verdict, Verdict::Fail, "{part_label} {label} bom=3: {first:?}");
            assert!(!first.checks_run.contains(&"COREPROP-TIMESTAMP"), "{part_label} {label} bom=3: {first:?}");
            assert!(!has(&first, "XML-INVALID-CHAR"), "{part_label} {label} bom=3: {first:?}");
            assert_finding(&first, "XML-MALFORMED", Some(part_name));
            for (enc, bytes) in bom3.into_iter().skip(1) {
                let rep = run(bytes);
                let tag = format!("no-markup {part_label} {label} ({enc}, bom=3)");
                assert_reports_grade_identically(&tag, &rep, &first);
                assert_eq!(rep.coverage_notes, first.coverage_notes, "{tag} notes mismatch");
                assert_eq!(rep.checks_run, first.checks_run, "{tag} checks_run mismatch");
            }
        }
    }

    // Literal NUL (`"\0"`, two-view no-markup): UTF-8 and BOM-bearing UTF-16 emit BOTH
    // `XML-INVALID-CHAR` (`U+0000`) and `XML-MALFORMED` (`text before the document element`),
    // matching the PR body (not `XML-MALFORMED` alone), and all 9 variants + 3-BOM controls Fail
    // with `COREPROP-TIMESTAMP` withheld and raw fallback equality at bom=0 UTF-16.
    for (part_label, part_name, run) in [
        ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
        ("rels", "_rels/.rels", &make_rels_report as &dyn Fn(Vec<u8>) -> Report),
    ] {
        let plain = run(b"\0".to_vec());
        assert_eq!(plain.verdict, Verdict::Fail, "no-markup {part_label} NUL plain: {plain:?}");
        assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
        assert!(assert_finding(&plain, "XML-INVALID-CHAR", Some(part_name)).message.contains("U+0000"));
        assert!(assert_finding(&plain, "XML-MALFORMED", Some(part_name)).message.contains("text before the document element"));
        for bom_count in 0..=3 {
            for (enc, bytes) in coreprop_encode_variants("\0", bom_count) {
                let rep = run(bytes.clone());
                let tag = format!("no-markup {part_label} NUL ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, run);
                }
                assert_reports_grade_identically(&tag, &rep, &plain);
                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }
}

#[test]
fn coreprop_stray_nul_after_whitespace_keeps_invalid_char_across_utf8_boms() {
    // Minor 1 regression: ambiguous whitespace + stray-NUL bytes (`0A 00`, `00 0A`, etc.) at 0 BOMs
    // must stay on the UTF-8 fallback and preserve XML-INVALID-CHAR (U+0000) + XML-MALFORMED
    // identically to 1-BOM and 2-BOM UTF-8 forms, on both `docProps/core.xml` and `_rels/.rels`.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels_report = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };

    let payloads: &[(&str, &[u8])] = &[
        ("LF+NUL (0A 00)", &[0x0A, 0x00]),
        ("NUL+LF (00 0A)", &[0x00, 0x0A]),
        ("CR+NUL (0D 00)", &[0x0D, 0x00]),
        ("NUL+CR (00 0D)", &[0x00, 0x0D]),
        ("TAB+NUL (09 00)", &[0x09, 0x00]),
        ("NUL+TAB (00 09)", &[0x00, 0x09]),
        ("SP+NUL (20 00)", &[0x20, 0x00]),
        ("NUL+SP (00 20)", &[0x00, 0x20]),
        ("CRLF alternating NULs LE", &[0x0D, 0x00, 0x0A, 0x00]),
        ("CRLF alternating NULs BE", &[0x00, 0x0D, 0x00, 0x0A]),
    ];

    for &(label, payload) in payloads {
        // Core part
        let core_bom0 = coreprop_validate_raw_core(payload.to_vec());
        let core_bom1 = coreprop_validate_raw_core([UTF8_BOM, payload].concat());
        let core_bom2 = coreprop_validate_raw_core([UTF8_BOM, UTF8_BOM, payload].concat());
        assert_eq!(core_bom0.verdict, Verdict::Fail, "core {label} bom=0: {core_bom0:?}");
        assert!(!core_bom0.checks_run.contains(&"COREPROP-TIMESTAMP"), "core {label} bom=0: {core_bom0:?}");
        let invalid = assert_finding(&core_bom0, "XML-INVALID-CHAR", Some("docProps/core.xml"));
        assert_eq!(invalid.severity, Severity::Corrupt, "core {label} bom=0: {invalid:?}");
        assert!(invalid.message.contains("U+0000"), "core {label} bom=0: {}", invalid.message);
        let malformed = assert_finding(&core_bom0, "XML-MALFORMED", Some("docProps/core.xml"));
        assert!(malformed.message.contains("text before the document element"), "core {label} bom=0: {}", malformed.message);
        for (bom_label, rep) in [("bom=1", &core_bom1), ("bom=2", &core_bom2)] {
            assert_reports_grade_identically(&format!("core {label} ({bom_label})"), rep, &core_bom0);
            assert_eq!(rep.checks_run, core_bom0.checks_run, "core {label} ({bom_label}) checks_run mismatch");
        }

        // Package relationships part (`_rels/.rels`)
        let rels_bom0 = make_rels_report(payload.to_vec());
        let rels_bom1 = make_rels_report([UTF8_BOM, payload].concat());
        let rels_bom2 = make_rels_report([UTF8_BOM, UTF8_BOM, payload].concat());
        assert_eq!(rels_bom0.verdict, Verdict::Fail, "rels {label} bom=0: {rels_bom0:?}");
        assert!(!rels_bom0.checks_run.contains(&"COREPROP-TIMESTAMP"), "rels {label} bom=0: {rels_bom0:?}");
        let rels_invalid = assert_finding(&rels_bom0, "XML-INVALID-CHAR", Some("_rels/.rels"));
        assert_eq!(rels_invalid.severity, Severity::Corrupt, "rels {label} bom=0: {rels_invalid:?}");
        assert!(rels_invalid.message.contains("U+0000"), "rels {label} bom=0: {}", rels_invalid.message);
        let rels_malformed = assert_finding(&rels_bom0, "XML-MALFORMED", Some("_rels/.rels"));
        assert!(rels_malformed.message.contains("text before the document element"), "rels {label} bom=0: {}", rels_malformed.message);
        for (bom_label, rep) in [("bom=1", &rels_bom1), ("bom=2", &rels_bom2)] {
            assert_reports_grade_identically(&format!("rels {label} ({bom_label})"), rep, &rels_bom0);
            assert_eq!(rep.checks_run, rels_bom0.checks_run, "rels {label} ({bom_label}) checks_run mismatch");
        }
    }
}

#[test]
fn coreprop_pre_markup_non_whitespace_bomless_utf16_agrees_across_bom_multiplicity() {
    // Under the scope cut, these non-at-0 pre-markup shapes agree across UTF-8 (0/1/2 BOMs) and
    // BOM-bearing UTF-16LE/BE (1/2 BOMs), while BOM-less UTF-16LE/BE (0 BOMs) take the UTF-8
    // fallback by construction (for these shapes: Fail, COREPROP-TIMESTAMP withheld, identical to
    // 1/2-BOM UTF-8 on those raw bytes).
    let body_bad = coreprop_bare_body("garbage");
    let body_ok = coreprop_bare_body("2026-12-02T15:04:05Z");
    let pi = r#"<?xml-model href="a.rng" encoding="windows-1252"?>"#;

    let cases: &[(&str, String, bool)] = &[
        ("CRLF+NBSP+DOCTYPE refused body", format!("\r\n\u{00A0}<!DOCTYPE cp:coreProperties>{body_bad}"), true),
        ("CRLF+NBSP+DOCTYPE clean body", format!("\r\n\u{00A0}<!DOCTYPE cp:coreProperties>{body_ok}"), true),
        ("CRLF+EMSPACE+DOCTYPE refused body", format!("\r\n\u{2003}<!DOCTYPE cp:coreProperties>{body_bad}"), true),
        ("NBSP+DOCTYPE (0 leading ws)", format!("\u{00A0}<!DOCTYPE cp:coreProperties>{body_bad}"), true),
        ("EMSPACE+DOCTYPE (0 leading ws)", format!("\u{2003}<!DOCTYPE cp:coreProperties>{body_bad}"), true),
        ("ASCII+DOCTYPE (0 leading ws)", format!("x<!DOCTYPE cp:coreProperties>{body_bad}"), true),
        ("CRLF+emoji+DOCTYPE", format!("\r\n\u{1F600}<!DOCTYPE cp:coreProperties>{body_bad}"), true),
        ("emoji+DOCTYPE (0 leading ws)", format!("\u{1F600}<!DOCTYPE cp:coreProperties>{body_bad}"), true),
        ("CRLF+NBSP+root (no DOCTYPE)", format!("\r\n\u{00A0}{body_bad}"), false),
        ("CRLF+NBSP+xml-model PI", format!("\r\n\u{00A0}{pi}{body_bad}"), false),
    ];

    for (label, xml, expect_doctype) in cases {
        let plain = coreprop_validate_raw_core(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, Verdict::Fail, "{label} plain: {plain:?}");
        assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} plain: {plain:?}");
        assert_eq!(has(&plain, "XML-DOCTYPE"), *expect_doctype, "{label} plain DOCTYPE: {plain:?}");
        assert!(!has(&plain, "XML-INVALID-CHAR"), "{label} plain must not emit XML-INVALID-CHAR: {plain:?}");
        let malformed = assert_finding(&plain, "XML-MALFORMED", Some("docProps/core.xml"));
        assert!(malformed.message.contains("text before the document element"), "{label} plain: {}", malformed.message);
        assert!(
            plain.coverage_notes.iter().any(|n| n.contains("docProps/core.xml is present but does not parse")),
            "{label} plain notes: {:?}",
            plain.coverage_notes
        );
        assert!(
            !plain.coverage_notes.iter().any(|n| n.contains("could not be decoded")),
            "{label} plain must not emit decode-loss note: {:?}",
            plain.coverage_notes
        );

        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(xml, bom_count) {
                let rep = coreprop_validate_raw_core(bytes.clone());
                let tag = format!("{label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &coreprop_validate_raw_core);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }

        // Three BOMs still agree across all three encodings.
        let bom3 = coreprop_encode_variants(xml, 3);
        let first = coreprop_validate_raw_core(bom3[0].1.clone());
        for (enc, bytes) in bom3.into_iter().skip(1) {
            let rep = coreprop_validate_raw_core(bytes);
            let tag = format!("{label} ({enc}, bom=3)");
            assert_reports_grade_identically(&tag, &rep, &first);
            assert_eq!(rep.checks_run, first.checks_run, "{tag} checks_run mismatch");
        }
    }

    // Truncated trailing byte after `\r\n\u{00A0}<!DOCTYPE cp:coreProperties>` in BOM-bearing
    // UTF-16LE/BE (1/2 BOMs) recovers XML-DOCTYPE via decoded_prefix; BOM-less (0) takes the
    // UTF-8 fallback.
    let trunc_xml = format!("\r\n\u{00A0}<!DOCTYPE cp:coreProperties>{body_ok}");
    for (enc_idx, enc_name) in [(1usize, "utf16le"), (2usize, "utf16be")] {
        let mut bom1_bytes = coreprop_encode_variants(&trunc_xml, 1)[enc_idx].1.clone();
        bom1_bytes.push(0x00);
        let bom1 = coreprop_validate_raw_core(bom1_bytes);
        assert!(has(&bom1, "XML-DOCTYPE"), "truncated {enc_name} bom=1 should recover DOCTYPE: {bom1:?}");
        assert!(has(&bom1, "XML-MALFORMED"), "truncated {enc_name} bom=1: {bom1:?}");
        let mut bom2_bytes = coreprop_encode_variants(&trunc_xml, 2)[enc_idx].1.clone();
        bom2_bytes.push(0x00);
        let bom2 = coreprop_validate_raw_core(bom2_bytes);
        assert_reports_grade_identically(&format!("truncated NBSP+DOCTYPE ({enc_name}, bom=2)"), &bom2, &bom1);
        assert_eq!(bom2.checks_run, bom1.checks_run, "truncated NBSP+DOCTYPE ({enc_name}, bom=2) checks_run mismatch");

        let mut bom0_bytes = coreprop_encode_variants(&trunc_xml, 0)[enc_idx].1.clone();
        bom0_bytes.push(0x00);
        let bom0 = coreprop_validate_raw_core(bom0_bytes.clone());
        assert_bomless_non_at_zero_fallback(&format!("truncated NBSP+DOCTYPE ({enc_name}, bom=0)"), &bom0_bytes, &bom0, &coreprop_validate_raw_core);
    }
}

#[test]
fn coreprop_rels_pre_markup_non_whitespace_bomless_utf16_agrees_across_bom_multiplicity() {
    // Non-at-0 pre-markup `_rels/.rels` shapes: UTF-8 (0/1/2) and BOM-bearing UTF-16LE/BE (1/2)
    // agree identically (XML-DOCTYPE recovered, no read/join loss notes), while BOM-less UTF-16
    // (0) takes the UTF-8 fallback by construction under the scope cut.
    let make_rels_report = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let rels_body = format!(
        concat!(
            r#"<!DOCTYPE Relationships>"#,
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    );

    for (label, prefix) in [
        ("CRLF+NBSP rels DOCTYPE", "\r\n\u{00A0}"),
        ("CRLF+EMSPACE rels DOCTYPE", "\r\n\u{2003}"),
        ("NBSP rels DOCTYPE (0 leading ws)", "\u{00A0}"),
        ("EMSPACE rels DOCTYPE (0 leading ws)", "\u{2003}"),
    ] {
        let rels = format!("{prefix}{rels_body}");
        let plain = make_rels_report(rels.as_bytes().to_vec());
        assert_eq!(plain.verdict, Verdict::Fail, "{label} plain: {plain:?}");
        assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} plain: {plain:?}");
        assert_finding(&plain, "XML-DOCTYPE", Some("_rels/.rels"));
        let malformed = assert_finding(&plain, "XML-MALFORMED", Some("_rels/.rels"));
        assert!(malformed.message.contains("text before the document element"), "{label} plain: {}", malformed.message);
        assert!(!has(&plain, "XML-INVALID-CHAR"), "{label} plain must not emit XML-INVALID-CHAR: {plain:?}");
        assert!(
            !plain.coverage_notes.iter().any(|n| n.contains("declarations could not be read") || n.contains("were not fully examined")),
            "{label} plain must not emit read/join loss notes: {:?}",
            plain.coverage_notes
        );

        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&rels, bom_count) {
                let rep = make_rels_report(bytes.clone());
                let tag = format!("{label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &make_rels_report);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }
}

#[test]
fn coreprop_bomless_utf16_stray_byte_controls_remain_utf8() {
    // Non-at-0 stray-byte controls stay on UTF-8 across 0/1/2 UTF-8 BOMs without losing
    // XML-INVALID-CHAR. (Payloads beginning `3C 00` / `00 3C` at byte 0 are probed explicitly as
    // the retained at-0 collision in `coreprop_r8_at_zero_collision_probe`.)
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let body = coreprop_bare_body("2026-12-02T15:04:05Z");
    let stray_core = format!(" \0{body}").into_bytes();

    let controls: &[(&str, &[u8], bool)] = &[
        ("stray NUL after SP before <r/>", b" \0<r/>", true),
        ("NUL before SP before <r/>", b"\0 <r/>", true),
        ("stray NUL after SP before core body", &stray_core, true),
        ("NUL prefix BE-like 00 00 00 <", &[0x00, 0x00, 0x00, b'<'], true),
        ("NUL prefix LE-like 00 00 < 00", &[0x00, 0x00, b'<', 0x00], true),
        ("double NUL", &[0x00, 0x00], true),
        ("odd-length LF+NUL+a", &[b'\n', 0x00, b'a'], true),
        ("odd-length NUL+LF+a", &[0x00, b'\n', b'a'], true),
        ("empty", b"", false),
        ("stray NUL + text + trailing <NUL", b" \0ab<\0", true),
        ("NUL + SP + text + trailing NUL<", b"\0 ab\0<", true),
        ("stray NUL + UTF-8 tag + interior <NUL", b" \0<r>foo<\0/r>", true),
        ("UTF-8 tag + even NUL<", b"<r>a\0</r>b", true),
        ("UTF-8 tag + interior <NULaNUL", b"<r>x<\0a\0</r>", true),
        ("UTF-8 text + tag + interior <NUL!NUL", b"fo<r>x<\0!\0>", true),
        ("CRLF + stray NUL + <r/>", b"\r\n\0<r/>", true),
        ("CRLF + < + stray NUL + r/>", b"\r\n<\0r/>", true),
        ("a + stray NUL + <r/>", b"a\0<r/>", true),
        ("NUL + a + <r/>", b"\0a<r/>", true),
        ("F1 26-byte earlier DOCTYPE + later LE triple", b" \0<!DOCTYPE r><r/>xx<\0a\0>\0", true),
        ("F1 short all-low-byte NUL+a+NUL+<r/>", b"\0a\0<r/>", true),
        ("F1 non-ASCII UTF-8 tag before LE triple", "<é><\0a\0>\0</é>".as_bytes(), true),
        ("F1 odd-offset non-ASCII UTF-8 tag before LE triple", "a<é><\0a\0>\0</é>".as_bytes(), true),
        ("F1 CJK UTF-8 tag before LE triple", "<雪><\0a\0>\0</雪>".as_bytes(), true),
        ("F1 4-byte UTF-8 tag before LE triple", "<\u{10000}><\0a\0>\0</\u{10000}>".as_bytes(), true),
        ("F1 NUL+SP+NUL+<", &[0x00, 0x20, 0x00, 0x3C], true),
        ("F1 SP+NUL+<+NUL", &[0x20, 0x00, 0x3C, 0x00], true),
        ("F1 NUL+SP+NUL+<r/>", b"\0 \0<r/>", true),
        ("F1 malformed UTF-8 <1> before LE triple", b" \0<1>x<\0a\0>\0", true),
        ("F1 malformed UTF-8 <> before LE triple", b" \0<>xx<\0a\0>\0", true),
        ("R8-F1 NUL+x+LE triple", b"\0x<\0a\0>\0", true),
        ("R8-F1 x+NUL+BE triple", b"x\0\0<\0a\0>", true),
        ("R8-F1 NUL+&amp;+LE triple", b"\0&amp;<\0a\0>\0", true),
        ("R8-F1 x+NUL+&amp;+y+NUL+LE triple", b"x\0&amp;y\0<\0a\0>\0", true),
    ];

    for &(label, payload, expect_invalid_char) in controls {
        let bom0 = coreprop_validate_raw_core(payload.to_vec());
        let bom1 = coreprop_validate_raw_core([UTF8_BOM, payload].concat());
        let bom2 = coreprop_validate_raw_core([UTF8_BOM, UTF8_BOM, payload].concat());
        assert_eq!(bom0.verdict, Verdict::Fail, "{label} bom=0: {bom0:?}");
        assert!(!bom0.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} bom=0: {bom0:?}");
        assert_eq!(has(&bom0, "XML-INVALID-CHAR"), expect_invalid_char, "{label} bom=0 invalid-char: {bom0:?}");
        for (bom_label, rep) in [("bom=1", &bom1), ("bom=2", &bom2)] {
            assert_reports_grade_identically(&format!("{label} ({bom_label})"), rep, &bom0);
            assert_eq!(rep.checks_run, bom0.checks_run, "{label} ({bom_label}) checks_run mismatch");
        }
    }
}

#[test]
fn coreprop_f1_first_evidence_utf8_controls_preserve_findings_across_boms() {
    // Non-at-0 UTF-8 controls (fix7 §1 + round-8 Finding 1 tripwire shapes) in both
    // `docProps/core.xml` and `_rels/.rels` keep UTF-8 ownership at 0 BOMs by construction and
    // match 1/2-BOM UTF-8 identically, preserving all earlier findings (`XML-DOCTYPE`,
    // `XML-INVALID-CHAR`, `XML-MALFORMED`).
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels_report = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };

    let primary = b" \0<!DOCTYPE r><r/>xx<\0a\0>\0";
    let primary_ff = [primary.as_slice(), &[0xFF]].concat();

    let utf8_cases: &[(&str, &[u8], bool, bool, Option<&str>)] = &[
        // (label, payload, expect_doctype, expect_invalid_char, expected_malformed_substr)
        ("26-byte earlier DOCTYPE + later LE triple", primary.as_slice(), true, true, Some("text before the document element")),
        ("26-byte + 0xFF prefix recovery", primary_ff.as_slice(), true, false, Some("index 26")),
        ("short all-low-byte NUL+a+NUL+<r/>", b"\0a\0<r/>", false, true, Some("text before the document element")),
        ("non-ASCII earlier UTF-8 name <é>", "<é><\0a\0>\0</é>".as_bytes(), false, true, None),
        ("R8-F1 NUL+x+LE triple", b"\0x<\0a\0>\0", false, true, Some("text before the document element")),
        ("R8-F1 BE mirror x+NUL+BE triple", b"x\0\0<\0a\0>", false, true, Some("text before the document element")),
        ("R8-F1 NUL+&amp;+LE triple", b"\0&amp;<\0a\0>\0", false, true, Some("text before the document element")),
        ("R8-F1 x+NUL+&amp;+y+NUL+LE triple", b"x\0&amp;y\0<\0a\0>\0", false, true, Some("text before the document element")),
        ("R8-F1 inherent collision NUL+SP+LE triple", b"\0 <\0a\0>\0", false, true, Some("text before the document element")),
    ];

    for &(label, payload, expect_doctype, expect_invalid_char, malformed_substr) in utf8_cases {
        for (part_label, part_name, run) in [
            ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", &make_rels_report as &dyn Fn(Vec<u8>) -> Report),
        ] {
            let bom0 = run(payload.to_vec());
            let bom1 = run([UTF8_BOM, payload].concat());
            let bom2 = run([UTF8_BOM, UTF8_BOM, payload].concat());
            assert_eq!(bom0.verdict, Verdict::Fail, "{part_label} {label} bom=0: {bom0:?}");
            assert!(!bom0.checks_run.contains(&"COREPROP-TIMESTAMP"), "{part_label} {label} bom=0: {bom0:?}");
            assert_eq!(has(&bom0, "XML-DOCTYPE"), expect_doctype, "{part_label} {label} DOCTYPE: {bom0:?}");
            assert_eq!(has(&bom0, "XML-INVALID-CHAR"), expect_invalid_char, "{part_label} {label} INVALID-CHAR: {bom0:?}");
            if expect_invalid_char {
                let invalid = assert_finding(&bom0, "XML-INVALID-CHAR", Some(part_name));
                assert!(invalid.message.contains("U+0000"), "{part_label} {label}: {}", invalid.message);
            }
            let malformed = assert_finding(&bom0, "XML-MALFORMED", Some(part_name));
            if let Some(substr) = malformed_substr {
                assert!(malformed.message.contains(substr), "{part_label} {label}: {}", malformed.message);
            }
            for (bom_label, rep) in [("bom=1", &bom1), ("bom=2", &bom2)] {
                assert_reports_grade_identically(&format!("{part_label} {label} ({bom_label})"), rep, &bom0);
                assert_eq!(rep.coverage_notes, bom0.coverage_notes, "{part_label} {label} ({bom_label}) notes mismatch");
                assert_eq!(rep.checks_run, bom0.checks_run, "{part_label} {label} ({bom_label}) checks_run mismatch");
            }
        }
    }
}

#[test]
fn coreprop_f2_u0100_prefixed_bomless_utf16_agrees_across_bom_multiplicity() {
    // Non-at-0 U+0100 / CRLF+U+0100 / U+2000 prefixes: under the scope cut, UTF-8 (0/1/2) and
    // BOM-bearing UTF-16 (1/2) agree identically (including XML-DOCTYPE, ID-COMMENT-REF, REF-NOTE,
    // and odd-byte truncation recovery), while BOM-less UTF-16 (0) takes the UTF-8 fallback by
    // construction.
    let make_rels_report = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let rels_body = format!(
        concat!(
            r#"<!DOCTYPE Relationships>"#,
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    );
    let core_bad = format!("<!DOCTYPE cp:coreProperties>{}", coreprop_bare_body("garbage"));
    let core_ok = format!("<!DOCTYPE cp:coreProperties>{}", coreprop_bare_body("2026-12-02T15:04:05Z"));

    for (prefix_label, prefix) in [("U+0100", "\u{0100}"), ("CRLF+U+0100", "\r\n\u{0100}"), ("U+2000", "\u{2000}"), ("ASCII x", "x")] {
        // Core part
        for (body_label, body) in [("garbage", core_bad.as_str()), ("valid-ts", core_ok.as_str())] {
            let xml = format!("{prefix}{body}");
            let plain = coreprop_validate_raw_core(xml.as_bytes().to_vec());
            assert_eq!(plain.verdict, Verdict::Fail, "core {prefix_label} {body_label}: {plain:?}");
            assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
            assert_finding(&plain, "XML-DOCTYPE", Some("docProps/core.xml"));
            assert!(!has(&plain, "XML-INVALID-CHAR"), "core {prefix_label} {body_label}: {plain:?}");
            let m = assert_finding(&plain, "XML-MALFORMED", Some("docProps/core.xml"));
            assert!(m.message.contains("text before the document element"), "core {prefix_label}: {}", m.message);
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(&xml, bom_count) {
                    let rep = coreprop_validate_raw_core(bytes.clone());
                    let tag = format!("F2 core {prefix_label} {body_label} ({enc}, bom={bom_count})");
                    if bom_count == 0 && enc != "utf8" {
                        assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &coreprop_validate_raw_core);
                        assert!(!has(&rep, "XML-DOCTYPE"), "{tag} loses XML-DOCTYPE under m5 malformed post-0 markup class");
                    } else {
                        assert_reports_grade_identically(&tag, &rep, &plain);
                        assert_eq!(rep.coverage_notes, plain.coverage_notes, "{tag} notes mismatch");
                        assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                    }
                }
            }
            // Trailing odd byte `0x01`: BOM-bearing UTF-16 (1/2) agrees and recovers XML-DOCTYPE;
            // BOM-less UTF-16 (0) takes the UTF-8 fallback.
            for (enc_idx, enc_name) in [(1usize, "utf16le"), (2usize, "utf16be")] {
                let mut bom1_bytes = coreprop_encode_variants(&xml, 1)[enc_idx].1.clone();
                bom1_bytes.push(0x01);
                let bom1 = coreprop_validate_raw_core(bom1_bytes);
                assert_finding(&bom1, "XML-DOCTYPE", Some("docProps/core.xml"));
                let m = assert_finding(&bom1, "XML-MALFORMED", Some("docProps/core.xml"));
                assert!(m.message.contains("truncated unit"), "F2 core trunc {enc_name}: {}", m.message);

                let mut bom2_bytes = coreprop_encode_variants(&xml, 2)[enc_idx].1.clone();
                bom2_bytes.push(0x01);
                let bom2 = coreprop_validate_raw_core(bom2_bytes);
                let tag2 = format!("F2 core trunc {prefix_label} {body_label} ({enc_name}, bom=2)");
                assert_reports_grade_identically(&tag2, &bom2, &bom1);
                assert_eq!(bom2.checks_run, bom1.checks_run, "{tag2} checks_run mismatch");

                let mut bom0_bytes = coreprop_encode_variants(&xml, 0)[enc_idx].1.clone();
                bom0_bytes.push(0x01);
                let bom0 = coreprop_validate_raw_core(bom0_bytes.clone());
                assert_bomless_non_at_zero_fallback(
                    &format!("F2 core trunc {prefix_label} {body_label} ({enc_name}, bom=0)"),
                    &bom0_bytes,
                    &bom0,
                    &coreprop_validate_raw_core,
                );
            }
        }

        // Relationships part (`_rels/.rels`) — m5 malformed post-0 markup exception class.
        assert_m5_post_zero_rels_split(prefix_label, &format!("{prefix}{rels_body}"), &make_rels_report);
    }
}

fn assert_m5_post_zero_rels_split(prefix_label: &str, rels: &str, make_rels_report: &dyn Fn(Vec<u8>) -> Report) {
    let plain = make_rels_report(rels.as_bytes().to_vec());
    assert_eq!(plain.verdict, Verdict::Fail, "rels {prefix_label}: {plain:?}");
    assert_eq!(plain.checks_run.len(), 58, "rels {prefix_label} checks: {:?}", plain.checks_run);
    assert_eq!(plain.coverage_notes.len(), 1, "rels {prefix_label} notes: {:?}", plain.coverage_notes);
    assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert!(plain.checks_run.contains(&"ID-COMMENT-REF"), "rels {prefix_label} should run ID-COMMENT-REF: {:?}", plain.checks_run);
    assert!(plain.checks_run.contains(&"REF-NOTE"), "rels {prefix_label} should run REF-NOTE: {:?}", plain.checks_run);
    assert_finding(&plain, "XML-DOCTYPE", Some("_rels/.rels"));
    assert!(!has(&plain, "XML-INVALID-CHAR"), "rels {prefix_label}: {plain:?}");
    assert!(
        !plain.coverage_notes.iter().any(|n| n.contains("declarations could not be read") || n.contains("were not fully examined")),
        "rels {prefix_label} notes: {:?}",
        plain.coverage_notes
    );
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(rels, bom_count) {
            let rep = make_rels_report(bytes.clone());
            let tag = format!("F2 rels {prefix_label} ({enc}, bom={bom_count})");
            if bom_count == 0 && enc != "utf8" {
                assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, make_rels_report);
                assert!(!has(&rep, "XML-DOCTYPE"), "{tag} loses XML-DOCTYPE: {rep:?}");
                assert_finding(&rep, "XML-INVALID-CHAR", Some("_rels/.rels"));
                assert_eq!(rep.checks_run.len(), 56, "{tag} checks: {:?}", rep.checks_run);
                assert!(!rep.checks_run.contains(&"ID-COMMENT-REF"), "{tag}");
                assert!(!rep.checks_run.contains(&"REF-NOTE"), "{tag}");
                assert_eq!(rep.coverage_notes.len(), 3, "{tag} notes: {:?}", rep.coverage_notes);
            } else {
                assert_reports_grade_identically(&tag, &rep, &plain);
                assert_eq!(rep.coverage_notes, plain.coverage_notes, "{tag} notes mismatch");
                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }
    // Trailing odd byte `0x01` on rels: BOM-bearing UTF-16 (1/2) agrees; bom=0 takes fallback.
    for (enc_idx, enc_name) in [(1usize, "utf16le"), (2usize, "utf16be")] {
        let mut bom1_bytes = coreprop_encode_variants(rels, 1)[enc_idx].1.clone();
        bom1_bytes.push(0x01);
        let bom1 = make_rels_report(bom1_bytes);
        assert_finding(&bom1, "XML-DOCTYPE", Some("_rels/.rels"));

        let mut bom2_bytes = coreprop_encode_variants(rels, 2)[enc_idx].1.clone();
        bom2_bytes.push(0x01);
        let bom2 = make_rels_report(bom2_bytes);
        let tag2 = format!("F2 rels trunc {prefix_label} ({enc_name}, bom=2)");
        assert_reports_grade_identically(&tag2, &bom2, &bom1);
        assert_eq!(bom2.checks_run, bom1.checks_run, "{tag2} checks_run mismatch");

        let mut bom0_bytes = coreprop_encode_variants(rels, 0)[enc_idx].1.clone();
        bom0_bytes.push(0x01);
        let bom0 = make_rels_report(bom0_bytes.clone());
        assert_bomless_non_at_zero_fallback(&format!("F2 rels trunc {prefix_label} ({enc_name}, bom=0)"), &bom0_bytes, &bom0, make_rels_report);
    }
}

#[test]
fn coreprop_invalid_utf8_malformed_index_matches_across_bom_multiplicity() {
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let payload = [b"\r\n<!DOCTYPE cp:coreProperties>".as_slice(), &[0xFF]].concat();
    let bom0 = coreprop_validate_raw_core(payload.clone());
    let bom1 = coreprop_validate_raw_core([UTF8_BOM, &payload].concat());
    let bom2 = coreprop_validate_raw_core([UTF8_BOM, UTF8_BOM, &payload].concat());

    assert_eq!(bom0.verdict, Verdict::Fail, "bom0: {bom0:?}");
    assert!(has(&bom0, "XML-DOCTYPE"), "bom0 should recover DOCTYPE: {bom0:?}");
    let malformed = assert_finding(&bom0, "XML-MALFORMED", Some("docProps/core.xml"));
    assert!(malformed.message.ends_with("index 30"), "bom0 message should end in index 30: {}", malformed.message);
    assert!(!bom0.checks_run.contains(&"COREPROP-TIMESTAMP"), "bom0: {bom0:?}");

    for (label, rep) in [("utf8 bom=1", &bom1), ("utf8 bom=2", &bom2)] {
        assert_reports_grade_identically(label, rep, &bom0);
        assert_eq!(rep.checks_run, bom0.checks_run, "{label} checks_run mismatch");
    }
}

#[test]
fn coreprop_full_nine_variant_matrix_sweep_under_scope_cut() {
    // Full 9-variant matrix (UTF-8 / UTF-16LE / UTF-16BE x 0/1/2 BOMs) over all delta-review
    // sweep shapes plus round-8 shapes under THE SCOPE CUT:
    // - Every at-0 markup shape (`xml.starts_with('<')`) agrees identically across all 9 variants.
    // - Every non-at-0 markup shape in this matrix (not carrying a recognized BOM signature and
    //   not beginning with UTF-8 `00 3C`, whose raw UTF-16 bytes do not form valid UTF-8 XML)
    //   agrees across the 7 explicit/UTF-8 forms (`utf8` 0/1/2 + `utf16` 1/2), while `bom=0`
    //   UTF-16LE/BE takes the UTF-8 fallback by construction (Fail, `COREPROP-TIMESTAMP` withheld,
    //   matching 1/2-BOM UTF-8 on those raw bytes).
    // - Two-view no-markup shapes (no `<` or `&` in either view, no leading BOM signature) on the
    //   selected core or `_rels/.rels` in this supported Transitional context within byte limits
    //   satisfy the named exception (Fail, check withheld, fallback equality on raw bytes, 0
    //   counters).
    let body_bad = coreprop_bare_body("garbage");
    let body_ok = coreprop_bare_body("2026-12-02T15:04:05Z");
    let make_rels_report = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };

    let mut core_shapes: Vec<(String, String)> = Vec::new();

    // 1. Leading whitespace x prolog forms (valid, lookalike PIs, comments, real/misplaced XMLDecl, non-XML ws).
    let prologs = [
        ("none", ""),
        ("xml-decl-plain", r#"<?xml version="1.0"?>"#),
        ("xml-decl-utf16", r#"<?xml version="1.0" encoding="UTF-16"?>"#),
        ("xml-decl-unsupported", r#"<?xml version="1.0" encoding="windows-1252"?>"#),
        ("pi-xml-model", "<?xml-model href='a.rng' encoding='windows-1252'?>"),
        ("pi-xml-stylesheet", r#"<?xml-stylesheet type="text/xsl" href="a.xsl"?>"#),
        ("pi-xmlfoo", r#"<?xmlfoo encoding="windows-1252"?>"#),
        ("pi-upper-XML", r#"<?XML version="1.0" encoding="windows-1252"?>"#),
        ("pi-r8-f2-013c", "<?\u{013C}\u{4141}?>"),
        ("pi-r8-f2-3c01", "<?\u{3C01}\u{4141}?>"),
        ("comment-decl-lookalike", r#"<!-- <?xml version="1.0" encoding="windows-1252"?> -->"#),
        ("non-xml-ws-ff-decl", "<?xml\u{000C}version=\"1.0\" encoding=\"windows-1252\"?>"),
        ("non-xml-ws-nbsp-decl", "<?xml\u{00A0}version=\"1.0\" encoding=\"windows-1252\"?>"),
        ("myencoding-decl", r#"<?xml version="1.0" myencoding="windows-1252"?>"#),
        ("quoted-encoding-decl", r#"<?xml version="1.0" version="encoding='windows-1252'"?>"#),
        ("pre-markup-nbsp", "\u{00A0}"),
        ("pre-markup-emspace", "\u{2003}"),
        ("pre-markup-u0100", "\u{0100}"),
        ("pre-markup-u2000", "\u{2000}"),
        ("pre-markup-nul", "\u{0000}"),
        ("pre-markup-cyrillic-m", "\u{043C}"),
        ("pre-markup-emoji-3c", "\u{1F63C}"),
        ("pre-markup-straddle-013c", "\u{013C}\u{4141}"),
        ("pre-markup-straddle-3c01", "\u{3C01}\u{4141}"),
        ("pre-markup-ascii", "junk"),
    ];
    for (ws_label, ws) in [("empty", ""), ("sp", " "), ("lf", "\n"), ("crlf", "\r\n"), ("mixed", "\r\n\t ")] {
        for (p_label, prolog) in prologs {
            core_shapes.push((format!("prolog {ws_label}+{p_label}"), format!("{ws}{prolog}{body_bad}")));
        }
    }

    // 2. DOCTYPE forms x leading whitespace (including pre-markup non-whitespace).
    let doctypes = [
        ("bare", "<!DOCTYPE cp:coreProperties>"),
        ("empty-subset", "<!DOCTYPE cp:coreProperties []>"),
        ("comment-subset", "<!DOCTYPE cp:coreProperties [<!-- c -->]>"),
        ("entity", r#"<!DOCTYPE cp:coreProperties [<!ENTITY e "v">]>"#),
        ("nested-entity", r#"<!DOCTYPE cp:coreProperties [<!ENTITY a "x"><!ENTITY b "&a;">]>"#),
        ("attlist", r#"<!DOCTYPE cp:coreProperties [<!ATTLIST cp:coreProperties a CDATA "v">]>"#),
        ("ext-system", r#"<!DOCTYPE cp:coreProperties SYSTEM "x.dtd">"#),
        ("ext-public", r#"<!DOCTYPE cp:coreProperties PUBLIC "-//X//Y//EN" "x.dtd">"#),
        ("mixed-case", "<!DocType cp:coreProperties>"),
        ("junk-after-subset", r#"<!DOCTYPE cp:coreProperties [<!ENTITY e "v">] junk>"#),
        ("missing-closure", r#"<!DOCTYPE cp:coreProperties [<!ENTITY e "v">"#),
    ];
    for (ws_label, ws) in [
        ("empty", ""),
        ("crlf", "\r\n"),
        ("crlf+nbsp", "\r\n\u{00A0}"),
        ("crlf+emspace", "\r\n\u{2003}"),
        ("nbsp", "\u{00A0}"),
        ("emspace", "\u{2003}"),
        ("u0100", "\u{0100}"),
        ("crlf+u0100", "\r\n\u{0100}"),
        ("nul", "\u{0000}"),
        ("crlf+nul", "\r\n\u{0000}"),
        ("straddle-013c", "\u{013C}\u{4141}"),
        ("straddle-3c01", "\u{3C01}\u{4141}"),
    ] {
        for (d_label, dt) in doctypes {
            core_shapes.push((format!("doctype {ws_label}+{d_label}"), format!("{ws}{dt}{body_ok}")));
        }
    }

    // 3. CRLF normalization + 4-byte UTF-8 char at 255 / 256 / 257 capture boundary.
    for (label, pad_len) in [("crlf-255", 250usize), ("crlf-256", 251usize), ("crlf-257", 252usize)] {
        let val = format!("\r\n{}\u{1F600}", "a".repeat(pad_len));
        core_shapes.push((label.to_string(), coreprop_bare_body(&val)));
    }

    // 4. Round-8 Finding 2 CJK root, Finding 3 complete rejected triples & truncated openers,
    //    AlternateContent abstention, foreign root, and core namespace-budget transitions.
    core_shapes.push((
        "r8-f2-cjk-root".to_string(),
        r#"<雪:coreProperties xmlns:雪="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#.to_string(),
    ));
    for (label, shape) in [
        ("r8-f3-lt1gt", "<1>"),
        ("r8-f3-lt1slashgt", "<1/>"),
        ("r8-f3-ltbanggt", "<!>"),
        ("r8-f3-ltaatgt", "<a@>"),
        ("r8-f3-ltaltgt", "<a<>"),
        ("r8-f3-trunc-lt", "<"),
        ("r8-f3-trunc-ltbang", "<!"),
        ("r8-f3-trunc-ltq", "<?"),
        ("r8-f3-trunc-ltslash", "</"),
        ("r8-f3-trunc-lta", "<a"),
    ] {
        core_shapes.push((label.to_string(), shape.to_string()));
    }
    core_shapes.push((
        "alternate-content".to_string(),
        concat!(
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
            r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14"><dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></mc:Choice></mc:AlternateContent>"#,
            r#"</cp:coreProperties>"#,
        )
        .to_string(),
    ));
    core_shapes.push(("foreign-root".to_string(), "<other/>".to_string()));
    for (label, ws, uri_len) in [
        ("core-ns-at0-within", "", 694usize),
        ("core-ns-at0-over", "", 695usize),
        ("core-ns-ws-within", " \n\r", 695usize),
        ("core-ns-ws-over", " \n\r", 696usize),
    ] {
        let uri_tail = "a".repeat(uri_len - "urn:".len());
        let attrs = r#"<p x:a=""/>"#.repeat(31);
        core_shapes.push((
            label.to_string(),
            format!(
                concat!(
                    "{ws}",
                    r#"<?xml-stylesheet type="text/xsl" href="a.xsl"?>"#,
                    r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                    r#"xmlns:x="urn:{uri_tail}" xmlns:dcterms="http://purl.org/dc/terms/" "#,
                    r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">{attrs}"#,
                    r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified></cp:coreProperties>"#,
                ),
                ws = ws,
                uri_tail = uri_tail,
                attrs = attrs,
            ),
        ));
    }

    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    for (label, xml) in &core_shapes {
        let starts_at_zero = xml.starts_with('<');
        let utf8_at_zero_be_collision = xml.as_bytes().starts_with(&[0x00, b'<']);
        let baseline = if utf8_at_zero_be_collision {
            // Restored Low control: raw `\0<...` in BOM-less UTF-8 starts `00 3C` and hits the
            // retained at-0 BE claim; all 6 marked forms (`utf8` 1/2 + `utf16le/be` 1/2) agree
            // with 1-BOM UTF-8, while unmarked UTF-16LE/BE (`00 00 ...`) take the raw UTF-8
            // fallback. Behind whitespace (e.g. `sp`/`lf`/`crlf`/`mixed` + `\0`), all 7 explicit/
            // UTF-8 forms agree with plain UTF-8 and unmarked UTF-16 takes the raw fallback.
            coreprop_validate_raw_core([UTF8_BOM, xml.as_bytes()].concat())
        } else {
            coreprop_validate_raw_core(xml.as_bytes().to_vec())
        };
        let utf16_baseline = (label == "prolog empty+xml-decl-utf16").then(|| {
            let report = coreprop_validate_raw_core(coreprop_encode_variants(xml, 0)[1].1.clone());
            assert!(report.coverage_notes.is_empty(), "{report:?}");
            assert_eq!(report.findings, baseline.findings);
            assert_eq!(report.checks_run, baseline.checks_run);
            report
        });
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(xml, bom_count) {
                let rep = coreprop_validate_raw_core(bytes.clone());
                let tag = format!("core matrix {label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc == "utf8" && utf8_at_zero_be_collision {
                    assert_eq!(rep.verdict, Verdict::Fail, "{tag}: {rep:?}");
                    assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}: {rep:?}");
                    assert!(!has(&rep, "XML-INVALID-CHAR"), "{tag} at-0 BE claim drops U+0000: {rep:?}");
                    assert!(!has(&rep, "XML-DOCTYPE"), "{tag} at-0 BE claim drops XML-DOCTYPE: {rep:?}");
                    let m = assert_finding(&rep, "XML-MALFORMED", Some("docProps/core.xml"));
                    if bytes.len().is_multiple_of(2) {
                        assert!(m.message.contains("tag not closed"), "{tag}: {}", m.message);
                    } else {
                        assert!(m.message.contains("truncated unit"), "{tag}: {}", m.message);
                    }
                } else if bom_count == 0 && enc != "utf8" && !starts_at_zero {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &coreprop_validate_raw_core);
                } else {
                    let expected = if enc == "utf8" { &baseline } else { utf16_baseline.as_ref().unwrap_or(&baseline) };
                    assert_reports_grade_identically(&tag, &rep, expected);
                    assert_eq!(rep.checks_run, baseline.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    // 5. Package relationships (`_rels/.rels`) matrix shapes.
    let core_rel = format!(r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#);
    let main_rel = r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;
    let rels_shapes: Vec<(String, String)> = vec![
        (
            "rels-nested-entity".to_string(),
            format!(
                r#"<?xml-model href='a.rng' encoding='windows-1252'?><!DOCTYPE Relationships [<!ENTITY inner '{core_rel}'><!ENTITY outer '&inner;'>]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{main_rel}&outer;</Relationships>"#
            ),
        ),
        (
            "rels-unsupported-decl".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="windows-1252"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{main_rel}{core_rel}</Relationships>"#
            ),
        ),
        (
            "rels-r8-f2-pi-013c".to_string(),
            format!(
                "<?\u{013C}\u{4141}?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-r8-f2-pi-3c01".to_string(),
            format!(
                "<?\u{3C01}\u{4141}?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        ("rels-r8-f3-lt1gt".to_string(), "<1>".to_string()),
        ("rels-r8-f3-lt1slashgt".to_string(), "<1/>".to_string()),
        ("rels-r8-f3-ltbanggt".to_string(), "<!>".to_string()),
        ("rels-r8-f3-ltaatgt".to_string(), "<a@>".to_string()),
        ("rels-r8-f3-ltaltgt".to_string(), "<a<>".to_string()),
        (
            "rels-crlf-nbsp-doctype".to_string(),
            format!(
                "\r\n\u{00A0}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-crlf-emspace-doctype".to_string(),
            format!(
                "\r\n\u{2003}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-nbsp-doctype-no-ws".to_string(),
            format!(
                "\u{00A0}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-emspace-doctype-no-ws".to_string(),
            format!(
                "\u{2003}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-u0100-doctype".to_string(),
            format!(
                "\u{0100}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-crlf-u0100-doctype".to_string(),
            format!(
                "\r\n\u{0100}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-u2000-doctype".to_string(),
            format!(
                "\u{2000}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-straddle-013c-doctype".to_string(),
            format!(
                "\u{013C}\u{4141}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
        (
            "rels-straddle-3c01-doctype".to_string(),
            format!(
                "\u{3C01}\u{4141}<!DOCTYPE Relationships><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{main_rel}{core_rel}</Relationships>"
            ),
        ),
    ];
    for (label, rels) in &rels_shapes {
        let baseline = make_rels_report(rels.as_bytes().to_vec());
        let starts_at_zero = rels.starts_with('<');
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(rels, bom_count) {
                let rep = make_rels_report(bytes.clone());
                let tag = format!("rels matrix {label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" && !starts_at_zero {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &make_rels_report);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &baseline);
                    assert_eq!(rep.checks_run, baseline.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    // 6. Named residual exception (two-view no-markup parts: no `<` or `&` in either the decoded
    //    text or the raw UTF-16 byte view, and no leading recognized BOM signature), tested on the
    //    selected core and package-level `_rels/.rels` in this supported Transitional context
    //    within byte limits: `bom=0` UTF-16LE/BE takes the UTF-8 fallback, matching 1/2-BOM UTF-8
    //    on the raw fallback bytes in findings, notes, and full `checks_run`, while keeping
    //    `Verdict::Fail` and `COREPROP-TIMESTAMP` withheld across all 9 variants.
    let long_ws = " \r".repeat(37);
    let no_markup_shapes: &[(&str, &str, bool, bool)] = &[
        ("LF", "\n", true, true),
        ("CR", "\r", true, true),
        ("TAB", "\t", true, true),
        ("SP", " ", true, true),
        ("mixed-ws", "\r\n\t ", true, true),
        ("long-ws", long_ws.as_str(), true, true),
        ("ascii-a", "a", false, true),
        ("emspace", "\u{2003}", false, true),
        ("nbsp", "\u{00A0}", false, false),
    ];
    for &(label, text, is_ws, utf8_decodable) in no_markup_shapes {
        for (part_label, part_name, run) in [
            ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", &make_rels_report as &dyn Fn(Vec<u8>) -> Report),
        ] {
            assert_no_markup_part_exception(part_label, part_name, label, text, is_ws, utf8_decodable, run);
        }
    }
}

#[test]
fn coreprop_r8_f1_tripwire_shapes_preserve_raw_utf8_fallback_across_boms() {
    // Delta round 6 Finding 1 (tripwire): every reviewer shape at 0 BOMs takes the UTF-8 fallback
    // by construction (no post-0 claim path exists), preserving XML-INVALID-CHAR (U+0000) and
    // matching 1/2-BOM UTF-8 identically on both `docProps/core.xml` and `_rels/.rels`.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let shapes: &[(&str, &[u8])] = &[
        ("NUL+x+LE triple", b"\0x<\0a\0>\0"),
        ("BE mirror x+NUL+BE triple", b"x\0\0<\0a\0>"),
        ("NUL+&amp;+LE triple", b"\0&amp;<\0a\0>\0"),
        ("x+NUL+&amp;+y+NUL+LE triple", b"x\0&amp;y\0<\0a\0>\0"),
        ("inherent collision NUL+SP+LE triple", b"\0 <\0a\0>\0"),
    ];
    for &(label, raw) in shapes {
        for (part_label, part_name, run) in [
            ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", &make_rels as &dyn Fn(Vec<u8>) -> Report),
        ] {
            let bom0 = run(raw.to_vec());
            let bom1 = run([UTF8_BOM, raw].concat());
            let bom2 = run([UTF8_BOM, UTF8_BOM, raw].concat());
            assert_eq!(bom0.verdict, Verdict::Fail, "{part_label} {label} bom=0: {bom0:?}");
            assert!(!bom0.checks_run.contains(&"COREPROP-TIMESTAMP"), "{part_label} {label} bom=0: {bom0:?}");
            let invalid = assert_finding(&bom0, "XML-INVALID-CHAR", Some(part_name));
            assert!(invalid.message.contains("U+0000"), "{part_label} {label}: {}", invalid.message);
            assert_finding(&bom0, "XML-MALFORMED", Some(part_name));
            for (bom_label, rep) in [("bom=1", &bom1), ("bom=2", &bom2)] {
                assert_reports_grade_identically(&format!("{part_label} {label} ({bom_label})"), rep, &bom0);
                assert_eq!(rep.checks_run, bom0.checks_run, "{part_label} {label} ({bom_label}) checks_run mismatch");
            }
        }
    }
}

#[test]
fn coreprop_r8_f2_valid_cjk_root_and_pi_prefixed_bodies_agree_across_all_nine() {
    // Delta round 6 Finding 2: both valid XML shapes begin with `<` at byte 0 (`3C 00` / `00 3C`),
    // so under the cut no name scan and no odd-offset stop gates them.
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };

    // 1. Valid CJK-namespaced coreProperties root Passes all 9 forms with 59 checks including COREPROP-TIMESTAMP.
    let cjk_root = r#"<雪:coreProperties xmlns:雪="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#;
    let cjk_plain = coreprop_validate_raw_core(cjk_root.as_bytes().to_vec());
    assert_eq!(cjk_plain.verdict, Verdict::Pass, "cjk root plain: {cjk_plain:?}");
    assert_eq!(cjk_plain.checks_run.len(), 59, "cjk root checks count: {:?}", cjk_plain.checks_run);
    assert!(cjk_plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert!(cjk_plain.findings.is_empty());
    assert!(cjk_plain.coverage_notes.is_empty());
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(cjk_root, bom_count) {
            let rep = coreprop_validate_raw_core(bytes);
            let tag = format!("F2 cjk root ({enc}, bom={bom_count})");
            assert_reports_grade_identically(&tag, &rep, &cjk_plain);
            assert_eq!(rep.checks_run, cjk_plain.checks_run, "{tag} checks_run mismatch");
        }
    }

    // 2. PI-prefixed bare core and two-relationship bodies agree across all 9 forms.
    let rels_two = format!(
        concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    );
    let clean_core = coreprop_bare_body("2026-12-02T15:04:05Z");
    for (pi_label, pi) in [("PI-013C-BE", "<?\u{013C}\u{4141}?>"), ("PI-3C01-LE", "<?\u{3C01}\u{4141}?>")] {
        let core_xml = format!("{pi}{clean_core}");
        let core_plain = coreprop_validate_raw_core(core_xml.as_bytes().to_vec());
        assert_eq!(core_plain.verdict, Verdict::Pass, "{pi_label} core plain: {core_plain:?}");
        assert_eq!(core_plain.checks_run.len(), 59);
        assert!(core_plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&core_xml, bom_count) {
                let rep = coreprop_validate_raw_core(bytes);
                let tag = format!("F2 core {pi_label} ({enc}, bom={bom_count})");
                assert_reports_grade_identically(&tag, &rep, &core_plain);
                assert_eq!(rep.checks_run, core_plain.checks_run, "{tag} checks_run mismatch");
            }
        }

        let rels_xml_s = format!("{pi}{rels_two}");
        let rels_plain = make_rels(rels_xml_s.as_bytes().to_vec());
        assert_eq!(rels_plain.verdict, Verdict::Fail, "{pi_label} rels plain: {rels_plain:?}");
        assert_eq!(rels_plain.checks_run.len(), 59);
        assert!(rels_plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
        let ts = assert_finding(&rels_plain, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((ts.severity, ts.evidence), (Severity::Error, Evidence::Observed));
        assert!(rels_plain.coverage_notes.is_empty());
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&rels_xml_s, bom_count) {
                let rep = make_rels(bytes);
                let tag = format!("F2 rels {pi_label} ({enc}, bom={bom_count})");
                assert_reports_grade_identically(&tag, &rep, &rels_plain);
                assert_eq!(rep.checks_run, rels_plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }
}

#[test]
fn coreprop_r8_f3_complete_rejected_triples_and_truncated_openers_agree() {
    // Delta round 6 Finding 3: test complete rejected triples (`<1>`, `<1/>`, `<!>`, `<a@>`,
    // `<a<>`) separately from truncated openers (`<`, `<!`, `<?`, `</`, `<a`) on both parts —
    // at byte 0 all 9 variants agree identically via the retained at-0 claim; past byte 0 the
    // UTF-8 fallback owns unmarked UTF-16 by construction.
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };

    let complete_rejected_triples = ["<1>", "<1/>", "<!>", "<a@>", "<a<>"];
    let truncated_openers = ["<", "<!", "<?", "</", "<a"];

    // 1. At byte 0: complete rejected triples agree across all 9 variants on both parts.
    for shape in complete_rejected_triples {
        for (part_label, run) in
            [("core", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report), ("rels", &make_rels as &dyn Fn(Vec<u8>) -> Report)]
        {
            let plain = run(shape.as_bytes().to_vec());
            assert!(!has(&plain, "XML-INVALID-CHAR"), "F3 complete {part_label} {shape:?}: {plain:?}");
            if shape == "<1/>" && part_label == "core" {
                assert_eq!(plain.verdict, Verdict::Incomplete, "F3 <1/> core plain: {plain:?}");
            } else {
                assert_eq!(plain.verdict, Verdict::Fail, "F3 complete {part_label} {shape:?}: {plain:?}");
            }
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(shape, bom_count) {
                    let rep = run(bytes);
                    let tag = format!("F3 at-0 complete {part_label} {shape:?} ({enc}, bom={bom_count})");
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    // 2. At byte 0: truncated openers agree across all 9 variants on both parts (tested separately).
    for shape in truncated_openers {
        for (part_label, run) in
            [("core", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report), ("rels", &make_rels as &dyn Fn(Vec<u8>) -> Report)]
        {
            let plain = run(shape.as_bytes().to_vec());
            assert_eq!(plain.verdict, Verdict::Fail, "F3 truncated {part_label} {shape:?}: {plain:?}");
            assert!(!has(&plain, "XML-INVALID-CHAR"), "F3 truncated {part_label} {shape:?}: {plain:?}");
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(shape, bom_count) {
                    let rep = run(bytes);
                    let tag = format!("F3 at-0 truncated {part_label} {shape:?} ({enc}, bom={bom_count})");
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    // 3. Past byte 0: both complete rejected triples and truncated openers agree across UTF-8
    //    (0/1/2) and BOM-bearing UTF-16 (1/2), while BOM-less UTF-16 (0) matches raw 1/2-BOM
    //    UTF-8 fallback by construction.
    for (kind, shapes) in [("complete", &complete_rejected_triples[..]), ("truncated", &truncated_openers[..])] {
        for prefix in [" ", "\u{2003}", "\r\n\u{00A0}"] {
            for shape in shapes {
                let xml = format!("{prefix}{shape}");
                for (part_label, run) in
                    [("core", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report), ("rels", &make_rels as &dyn Fn(Vec<u8>) -> Report)]
                {
                    let plain = run(xml.as_bytes().to_vec());
                    for bom_count in 0..=2 {
                        for (enc, bytes) in coreprop_encode_variants(&xml, bom_count) {
                            let rep = run(bytes.clone());
                            let tag = format!("F3 post-0 {kind} {part_label} {xml:?} ({enc}, bom={bom_count})");
                            if bom_count == 0 && enc != "utf8" {
                                assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, run);
                            } else {
                                assert_reports_grade_identically(&tag, &rep, &plain);
                                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn coreprop_r8_f4a_cross_unit_straddle_takes_fallback_and_pi_agrees() {
    // Delta round 6 Finding 4(a): cross-unit straddle (`\u{013C}\u{4141}` BE / `\u{3C01}\u{4141}`
    // LE before DOCTYPE + body) dies with the withdrawn odd-offset scan — BOTH unmarked UTF-16
    // orders take the UTF-8 fallback by construction (identical to 1/2-BOM UTF-8 on those raw
    // bytes), while all 7 explicit/UTF-8 forms preserve XML-DOCTYPE (and ID-COMMENT-REF / REF-NOTE
    // on rels). When wrapped in a PI at byte 0 (`<?\u{013C}\u{4141}?>` / `<?\u{3C01}\u{4141}?>`
    // before DOCTYPE + body), all 9 variants decode as UTF-16 and preserve XML-DOCTYPE.
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let rels_two = format!(
        concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    );
    let dt_core = format!("<!DOCTYPE cp:coreProperties>{}", coreprop_bare_body("2026-12-02T15:04:05Z"));
    let dt_rels = format!("<!DOCTYPE Relationships>{rels_two}");

    for (label, prefix) in [("straddle-013C", "\u{013C}\u{4141}"), ("straddle-3C01", "\u{3C01}\u{4141}")] {
        for (part_label, part_name, body, run) in [
            ("core", "docProps/core.xml", dt_core.as_str(), &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", dt_rels.as_str(), &make_rels as &dyn Fn(Vec<u8>) -> Report),
        ] {
            let xml = format!("{prefix}{body}");
            let plain = run(xml.as_bytes().to_vec());
            assert_eq!(plain.verdict, Verdict::Fail, "F4(a) {part_label} {label} plain: {plain:?}");
            assert_finding(&plain, "XML-DOCTYPE", Some(part_name));
            if part_label == "rels" {
                assert!(plain.checks_run.contains(&"ID-COMMENT-REF"));
                assert!(plain.checks_run.contains(&"REF-NOTE"));
            }
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(&xml, bom_count) {
                    let rep = run(bytes.clone());
                    let tag = format!("F4(a) {part_label} {label} ({enc}, bom={bom_count})");
                    if bom_count == 0 && enc != "utf8" {
                        assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, run);
                    } else {
                        assert_reports_grade_identically(&tag, &rep, &plain);
                        assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                    }
                }
            }

            let pi_xml = format!("<?{prefix}?>{body}");
            let pi_plain = run(pi_xml.as_bytes().to_vec());
            assert_finding(&pi_plain, "XML-DOCTYPE", Some(part_name));
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(&pi_xml, bom_count) {
                    let rep = run(bytes);
                    let tag = format!("F4(a) PI-at-0 {part_label} {label} ({enc}, bom={bom_count})");
                    assert_reports_grade_identically(&tag, &rep, &pi_plain);
                    assert_eq!(rep.checks_run, pi_plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }
}

#[test]
fn coreprop_r8_f4b_opposite_order_at_zero_collision() {
    // Delta round 6 Finding 4(b) (retained inference's priced collision — NOT fixed):
    // prefix `\u{3C00}\u{6100}\u{3E00}` claims opposite-order `<a>` at byte 0; swapped-bytes
    // valid body Fails on 7 explicit/UTF-8 forms and Passes with COREPROP-TIMESTAMP run on both
    // unmarked UTF-16 orders.
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let rels_two = format!(
        concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    );
    let clean_body = coreprop_bare_body("2026-12-02T15:04:05Z");
    let dt_core = format!("<!DOCTYPE cp:coreProperties>{clean_body}");
    let dt_rels = format!("<!DOCTYPE Relationships>{rels_two}");

    for (part_label, part_name, body, run) in [
        ("core", "docProps/core.xml", dt_core.as_str(), &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
        ("rels", "_rels/.rels", dt_rels.as_str(), &make_rels as &dyn Fn(Vec<u8>) -> Report),
    ] {
        let xml = format!("\u{3C00}\u{6100}\u{3E00}{body}");
        let plain = run(xml.as_bytes().to_vec());
        assert_finding(&plain, "XML-DOCTYPE", Some(part_name));
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&xml, bom_count) {
                let rep = run(bytes);
                let tag = format!("F4(b) opp-3C00 {part_label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" {
                    assert_eq!(rep.verdict, Verdict::Fail, "{tag}: {rep:?}");
                    assert!(!has(&rep, "XML-DOCTYPE"), "{tag}: opposite-order at-0 claim loses XML-DOCTYPE: {rep:?}");
                    let m = assert_finding(&rep, "XML-MALFORMED", Some(part_name));
                    assert!(m.message.contains("unclosed element"), "{tag}: {}", m.message);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
                }
            }
        }
    }

    let units: Vec<u16> = clean_body.encode_utf16().map(u16::swap_bytes).collect();
    let swapped = String::from_utf16(&units).expect("swapped ASCII UTF-16 units are valid BMP scalars");
    let swapped_plain = coreprop_validate_raw_core(swapped.as_bytes().to_vec());
    assert_eq!(swapped_plain.verdict, Verdict::Fail, "F4(b) swapped plain: {swapped_plain:?}");
    assert!(!swapped_plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
    let m = assert_finding(&swapped_plain, "XML-MALFORMED", Some("docProps/core.xml"));
    assert!(m.message.contains("text before the document element"), "{}", m.message);
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(&swapped, bom_count) {
            let rep = coreprop_validate_raw_core(bytes);
            let tag = format!("F4(b) swapped ({enc}, bom={bom_count})");
            if bom_count == 0 && enc != "utf8" {
                assert_eq!(rep.verdict, Verdict::Pass, "{tag}: opposite-order bytes are valid clean XML: {rep:?}");
                assert_eq!(rep.checks_run.len(), 59, "{tag} checks: {:?}", rep.checks_run);
                assert!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}");
                assert!(rep.findings.is_empty(), "{tag}: {:?}", rep.findings);
            } else {
                assert_reports_grade_identically(&tag, &rep, &swapped_plain);
                assert_eq!(rep.checks_run, swapped_plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }
}

fn coreprop_report_fingerprint(rep: &Report) -> String {
    let findings: Vec<_> = rep.findings.iter().map(|f| format!("{}:{:?}:{:?}:{:?}:{}", f.rule, f.severity, f.evidence, f.part, f.message)).collect();
    format!("{:?}|{:?}|{:?}|{:?}", rep.verdict, findings, rep.coverage_notes, rep.checks_run)
}

fn assert_f5_nine_variant_shape(
    part_label: &str,
    label: &str,
    sample: &str,
    expected_distinct: usize,
    expect_le_be_event_note: bool,
    run: &dyn Fn(Vec<u8>) -> Report,
) {
    let plain = run(sample.as_bytes().to_vec());
    assert_eq!(plain.verdict, Verdict::Fail, "F5 {part_label} {label} plain: {plain:?}");
    assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
    let mut distinct = std::collections::BTreeSet::new();
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(sample, bom_count) {
            let rep = run(bytes.clone());
            let tag = format!("F5 {part_label} {label} ({enc}, bom={bom_count})");
            distinct.insert(coreprop_report_fingerprint(&rep));
            assert_eq!(rep.verdict, Verdict::Fail, "{tag}");
            assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}");
            let expect_note = bom_count == 0 && enc != "utf8" && expect_le_be_event_note;
            assert_eq!(
                rep.coverage_notes.iter().any(|n| n.contains("exceeded the XML event budget")),
                expect_note,
                "{tag} notes: {:?}",
                rep.coverage_notes
            );
            if bom_count == 0 && enc != "utf8" {
                assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, run);
                if sample == "x\0&x;" {
                    assert_reports_grade_identically(&format!("{tag} vs plain"), &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run vs plain");
                }
            } else {
                assert_reports_grade_identically(&tag, &rep, &plain);
                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run mismatch");
            }
        }
    }
    assert_eq!(distinct.len(), expected_distinct, "F5 {part_label} {label} distinct report count across 9 variants");
}

#[test]
fn coreprop_r8_f5_reference_only_rels_residual_and_budget_bound() {
    // Delta round 6 Finding 5 / delta round 7 Finding 4 (m4 text branch — selector frozen,
    // 2,000,000 event bound kept): reports for reference-only parts (and parts whose raw UTF-16
    // bytes introduce `<` or `&`, such as lone U+2600 and lone U+413C) MAY differ across BOM
    // multiplicity on BOTH `_rels/.rels` and `docProps/core.xml` because unmarked UTF-16 falls
    // back to raw UTF-8 by construction. Pin ALL NINE variants on BOTH parts for every reviewer
    // shape, including lone U+413C and the full 9-variant `999,999` / `1,000,000` x `&x;`
    // event-budget boundary, verifying exact distinct-report counts and raw-fallback equality.
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };

    for (label, sample, rels_distinct, core_distinct) in [
        ("&amp;", "&amp;", 3usize, 3usize),
        ("&foo;", "&foo;", 3, 3),
        (" &amp;", " &amp;", 2, 2),
        ("&amp;&amp;", "&amp;&amp;", 3, 3),
        ("&aNBSP;", "&a\u{00A0};", 3, 3),
        ("x0&x;", "x\0&x;", 1, 1),
        ("U+2600", "\u{2600}", 3, 3),
        ("U+413C", "\u{413C}", 3, 2),
    ] {
        assert_f5_nine_variant_shape("rels", label, sample, rels_distinct, false, &make_rels);
        assert_f5_nine_variant_shape("core", label, sample, core_distinct, false, &coreprop_validate_raw_core);
    }

    // Specific diagnostic differences noted on `&amp;` for both parts.
    let amp_rels_plain = make_rels(b"&amp;".to_vec());
    assert!(has(&amp_rels_plain, "PKG-NO-MAIN"));
    assert_eq!(amp_rels_plain.coverage_notes.len(), 1);
    assert!(assert_finding(&amp_rels_plain, "XML-MALFORMED", Some("_rels/.rels")).message.contains("a reference before the document element"));
    let amp_rels_le0 = make_rels(coreprop_encode_variants("&amp;", 0)[1].1.clone());
    let amp_rels_be0 = make_rels(coreprop_encode_variants("&amp;", 0)[2].1.clone());
    for (tag, rep) in [("amp rels le0", &amp_rels_le0), ("amp rels be0", &amp_rels_be0)] {
        assert!(!has(rep, "PKG-NO-MAIN"), "{tag}: {rep:?}");
        assert_finding(rep, "XML-INVALID-CHAR", Some("_rels/.rels"));
        assert_eq!(rep.coverage_notes.len(), 3, "{tag} notes: {:?}", rep.coverage_notes);
        assert!(rep.coverage_notes.iter().any(|n| n.contains("were not fully examined")), "{tag}: {:?}", rep.coverage_notes);
    }
    assert!(assert_finding(&amp_rels_be0, "XML-MALFORMED", Some("_rels/.rels")).message.contains("text before the document element"));

    let amp_core_plain = coreprop_validate_raw_core(b"&amp;".to_vec());
    assert!(!has(&amp_core_plain, "XML-INVALID-CHAR"));
    assert!(assert_finding(&amp_core_plain, "XML-MALFORMED", Some("docProps/core.xml")).message.contains("a reference before the document element"));
    let amp_core_le0 = coreprop_validate_raw_core(coreprop_encode_variants("&amp;", 0)[1].1.clone());
    let amp_core_be0 = coreprop_validate_raw_core(coreprop_encode_variants("&amp;", 0)[2].1.clone());
    assert_finding(&amp_core_le0, "XML-INVALID-CHAR", Some("docProps/core.xml"));
    assert_finding(&amp_core_be0, "XML-INVALID-CHAR", Some("docProps/core.xml"));
    assert!(assert_finding(&amp_core_be0, "XML-MALFORMED", Some("docProps/core.xml")).message.contains("text before the document element"));
    assert_eq!(amp_core_le0.coverage_notes, amp_core_plain.coverage_notes);
    assert_eq!(amp_core_be0.coverage_notes, amp_core_plain.coverage_notes);

    // Full 9-variant comparison at 999,999 vs 1,000,000 repetitions of `&x;` on BOTH parts.
    for (count, expect_rels_note) in [(999_999usize, false), (1_000_000usize, true)] {
        let s = "&x;".repeat(count);
        let label = format!("{count}x&x;");
        assert_f5_nine_variant_shape("rels", &label, &s, 3, expect_rels_note, &make_rels);
        assert_f5_nine_variant_shape("core", &label, &s, 3, false, &coreprop_validate_raw_core);
    }
}

#[test]
fn coreprop_r8_f6_signature_preemption_residuals() {
    // Delta round 6 Finding 6: pre-existing BOM signature handling in `xml_encoding` runs before
    // inference and is unchanged by the scope cut; pin the four signature-preemption residuals.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };

    for (part_label, part_name, run) in [
        ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
        ("rels", "_rels/.rels", &make_rels as &dyn Fn(Vec<u8>) -> Report),
    ] {
        // 1. BE `\u{EFBB}\u{BFA0}` -> raw `EF BB BF A0`: +0 and +1 UTF-8 BOM -> index 0; +2 -> index 3 (3-BOM control).
        let raw_a0 = coreprop_encode_variants("\u{EFBB}\u{BFA0}", 0)[2].1.clone();
        assert_eq!(raw_a0, vec![0xEF, 0xBB, 0xBF, 0xA0]);
        for (extra_boms, expected_idx) in [(0usize, "index 0"), (1, "index 0"), (2, "index 3")] {
            let rep = run([UTF8_BOM.repeat(extra_boms), raw_a0.clone()].concat());
            assert_eq!(rep.verdict, Verdict::Fail, "F6 A0 {part_label} +{extra_boms}");
            let m = assert_finding(&rep, "XML-MALFORMED", Some(part_name));
            assert!(m.message.contains("invalid UTF-8") && m.message.ends_with(expected_idx), "F6 A0 {part_label} +{extra_boms}: {}", m.message);
        }

        // 2. BE `\u{EFBB}\u{BF20}` -> raw `EF BB BF 20`: +0/+1 -> no document element; +2 -> text before root.
        let raw_20 = coreprop_encode_variants("\u{EFBB}\u{BF20}", 0)[2].1.clone();
        assert_eq!(raw_20, vec![0xEF, 0xBB, 0xBF, 0x20]);
        for (extra_boms, expected_msg) in
            [(0usize, "the part has no document element"), (1, "the part has no document element"), (2, "text before the document element")]
        {
            let rep = run([UTF8_BOM.repeat(extra_boms), raw_20.clone()].concat());
            assert_eq!(rep.verdict, Verdict::Fail, "F6 20 {part_label} +{extra_boms}");
            let m = assert_finding(&rep, "XML-MALFORMED", Some(part_name));
            assert!(m.message.contains(expected_msg), "F6 20 {part_label} +{extra_boms}: {}", m.message);
        }

        // 3. Lone U+FFFE in LE (`FE FF`) and BE (`FF FE`) reads as an empty opposite-order BOM;
        //    prepending UTF-8 BOMs produces decode loss instead.
        for (enc_label, enc_idx) in [("LE", 1usize), ("BE", 2usize)] {
            let raw_fffe = coreprop_encode_variants("\u{FFFE}", 0)[enc_idx].1.clone();
            let r0 = run(raw_fffe.clone());
            assert_eq!(r0.verdict, Verdict::Fail);
            assert!(assert_finding(&r0, "XML-MALFORMED", Some(part_name)).message.contains("the part has no document element"));
            assert!(!r0.coverage_notes.iter().any(|n| n.contains("could not be decoded") || n.contains("declarations could not be read")));
            for extra_boms in [1usize, 2usize] {
                let r = run([UTF8_BOM.repeat(extra_boms), raw_fffe.clone()].concat());
                assert_eq!(r.verdict, Verdict::Fail);
                assert!(assert_finding(&r, "XML-MALFORMED", Some(part_name)).message.contains("invalid UTF-8"));
                assert!(
                    r.coverage_notes.iter().any(|n| n.contains("could not be decoded") || n.contains("declarations could not be read")),
                    "F6 FFFE {enc_label} {part_label} +{extra_boms}: {:?}",
                    r.coverage_notes
                );
            }
        }
    }

    // 4. `EF BB BF 41` pair before DOCTYPE + body: BE `\u{EFBB}\u{BF41}` and LE `\u{BBEF}\u{41BF}`
    //    strip `EF BB BF` as UTF-8 BOM at 0 BOMs, losing XML-DOCTYPE (and dropping ID-COMMENT-REF
    //    and REF-NOTE on rels), while 1/2-BOM UTF-16 and UTF-8 preserve XML-DOCTYPE.
    let rels_two = format!(
        concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    );
    let dt_core = format!("<!DOCTYPE cp:coreProperties>{}", coreprop_bare_body("2026-12-02T15:04:05Z"));
    let dt_rels = format!("<!DOCTYPE Relationships>{rels_two}");
    for (label, prefix, enc_idx) in [("BE EFBBBF41", "\u{EFBB}\u{BF41}", 2usize), ("LE BBEF41BF", "\u{BBEF}\u{41BF}", 1usize)] {
        for (part_label, part_name, body, run) in [
            ("core", "docProps/core.xml", dt_core.as_str(), &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", dt_rels.as_str(), &make_rels as &dyn Fn(Vec<u8>) -> Report),
        ] {
            let xml = format!("{prefix}{body}");
            let r0 = run(coreprop_encode_variants(&xml, 0)[enc_idx].1.clone());
            let r1 = run(coreprop_encode_variants(&xml, 1)[enc_idx].1.clone());
            assert_eq!(r0.verdict, Verdict::Fail, "F6 {label} {part_label} bom=0");
            assert!(!has(&r0, "XML-DOCTYPE"), "F6 {label} {part_label} bom=0 loses XML-DOCTYPE: {r0:?}");
            assert_finding(&r0, "XML-INVALID-CHAR", Some(part_name));
            assert_finding(&r1, "XML-DOCTYPE", Some(part_name));
            if part_label == "rels" {
                assert!(!r0.checks_run.contains(&"ID-COMMENT-REF"));
                assert!(!r0.checks_run.contains(&"REF-NOTE"));
                assert!(r1.checks_run.contains(&"ID-COMMENT-REF"));
                assert!(r1.checks_run.contains(&"REF-NOTE"));
            }
        }
    }
}

#[test]
fn coreprop_r8_at_zero_collision_probe() {
    // Explicit probe of the one retained inference's own collision: BOM-less UTF-8 payloads
    // starting with `<`+NUL (`3C 00`) are claimed as UTF-16LE, and payloads starting with NUL+`<`
    // (`00 3C`) are claimed as UTF-16BE — documented and priced in the PR body.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels = |raw_rels: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
        d.set("_rels/.rels", raw_rels);
        validate(&d)
    };
    let clean_core = coreprop_bare_body("2026-12-02T15:04:05Z");
    let valid_le_core = coreprop_encode_variants(&clean_core, 0)[1].1.clone();
    let valid_be_core = coreprop_encode_variants(&clean_core, 0)[2].1.clone();
    assert!(valid_le_core.starts_with(&[b'<', 0x00]));
    assert!(valid_be_core.starts_with(&[0x00, b'<']));
    assert!(std::str::from_utf8(&valid_le_core).is_ok(), "ASCII UTF-16LE bytes are also syntactically valid UTF-8 with NULs");
    assert!(std::str::from_utf8(&valid_be_core).is_ok(), "ASCII UTF-16BE bytes are also syntactically valid UTF-8 with NULs");

    // 1. `<`+NUL (`3C 00`) malformed payloads on both parts: claimed LE at 0 BOMs (losing U+0000),
    //    whereas 1/2 UTF-8 BOMs keep the UTF-8 reading with XML-INVALID-CHAR (U+0000).
    let lt_nul_dt = format!("<\0!DOCTYPE cp:coreProperties>{clean_core}").into_bytes();
    for (label, payload, expect_truncated_at_0) in [
        ("raw <NUL (3C 00)", &b"<\0"[..], false),
        ("odd <NUL r/>", b"<\0r/>", true),
        ("even <NUL a/>x", b"<\0a/>x", false),
        ("<NUL !DOCTYPE...", lt_nul_dt.as_slice(), false),
    ] {
        for (part_label, part_name, run) in [
            ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", &make_rels as &dyn Fn(Vec<u8>) -> Report),
        ] {
            let r0 = run(payload.to_vec());
            let r1 = run([UTF8_BOM, payload].concat());
            let r2 = run([UTF8_BOM, UTF8_BOM, payload].concat());
            assert_eq!(r0.verdict, Verdict::Fail, "AT0 {part_label} {label} bom=0: {r0:?}");
            assert!(!r0.checks_run.contains(&"COREPROP-TIMESTAMP"));
            assert!(!has(&r0, "XML-INVALID-CHAR"), "AT0 {part_label} {label} bom=0 claimed LE loses U+0000: {r0:?}");
            let m0 = assert_finding(&r0, "XML-MALFORMED", Some(part_name));
            if expect_truncated_at_0 {
                assert!(m0.message.contains("truncated unit"), "AT0 {part_label} {label}: {}", m0.message);
            }
            assert_finding(&r1, "XML-INVALID-CHAR", Some(part_name));
            assert_reports_grade_identically(&format!("AT0 {part_label} {label} bom1 vs bom2"), &r2, &r1);
            assert_eq!(r2.checks_run, r1.checks_run);
        }
    }

    // 2. Symmetric BE mirror (`00 3C`): raw `\0<` and `\0<!DOCTYPE cp:coreProperties>...` claimed
    //    BE at 0 BOMs, losing XML-INVALID-CHAR (and XML-DOCTYPE on DOCTYPE payloads) vs 1/2 UTF-8 BOMs.
    let nul_dt_core = format!("\0<!DOCTYPE cp:coreProperties>{clean_core}").into_bytes();
    for (label, payload, expect_doctype_at_bom1) in
        [("raw NUL< (00 3C)", &b"\0<"[..], false), ("NUL<!DOCTYPE core...>", nul_dt_core.as_slice(), true)]
    {
        for (part_label, part_name, run) in [
            ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", &make_rels as &dyn Fn(Vec<u8>) -> Report),
        ] {
            let r0 = run(payload.to_vec());
            let r1 = run([UTF8_BOM, payload].concat());
            let r2 = run([UTF8_BOM, UTF8_BOM, payload].concat());
            assert_eq!(r0.verdict, Verdict::Fail, "AT0 BE {part_label} {label} bom=0");
            assert!(!has(&r0, "XML-INVALID-CHAR"), "AT0 BE {part_label} {label} bom=0 loses U+0000");
            assert!(!has(&r0, "XML-DOCTYPE"), "AT0 BE {part_label} {label} bom=0 loses XML-DOCTYPE");
            assert_finding(&r1, "XML-INVALID-CHAR", Some(part_name));
            assert_eq!(has(&r1, "XML-DOCTYPE"), expect_doctype_at_bom1);
            assert_reports_grade_identically(&format!("AT0 BE {part_label} {label} bom1 vs bom2"), &r2, &r1);
            assert_eq!(r2.checks_run, r1.checks_run);
        }
    }

    // 3. Valid ASCII UTF-16LE (`3C 00 ...`) / UTF-16BE (`00 3C ...`) core bytes are also valid
    //    UTF-8 with NULs: at 0 BOMs they claim UTF-16 and Pass (59 checks, COREPROP-TIMESTAMP run);
    //    at 1/2 UTF-8 BOMs they decode as UTF-8 and Fail with XML-INVALID-CHAR U+0000.
    for (label, bytes) in [("UTF-16LE core bytes", valid_le_core.as_slice()), ("UTF-16BE core bytes", valid_be_core.as_slice())] {
        let r0 = coreprop_validate_raw_core(bytes.to_vec());
        let r1 = coreprop_validate_raw_core([UTF8_BOM, bytes].concat());
        let r2 = coreprop_validate_raw_core([UTF8_BOM, UTF8_BOM, bytes].concat());
        assert_eq!(r0.verdict, Verdict::Pass, "AT0 {label} bom=0: {r0:?}");
        assert_eq!(r0.checks_run.len(), 59);
        assert!(r0.checks_run.contains(&"COREPROP-TIMESTAMP"));
        assert_eq!(r1.verdict, Verdict::Fail, "AT0 {label} bom=1: {r1:?}");
        assert!(!r1.checks_run.contains(&"COREPROP-TIMESTAMP"));
        assert_finding(&r1, "XML-INVALID-CHAR", Some("docProps/core.xml"));
        assert_reports_grade_identically(&format!("AT0 {label} bom1 vs bom2"), &r2, &r1);
        assert_eq!(r2.checks_run, r1.checks_run);
    }
}

fn coreprop_two_rels_xml() -> String {
    format!(
        concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_CORE_PROPS = REL_CORE_PROPS,
    )
}

fn coreprop_bytes_as_utf16_logical(bytes: &[u8], little_endian: bool) -> String {
    let (pairs, rem) = bytes.as_chunks::<2>();
    assert!(rem.is_empty(), "expected even byte count, got {}", bytes.len());
    let units: Vec<u16> = pairs.iter().map(|&p| if little_endian { u16::from_le_bytes(p) } else { u16::from_be_bytes(p) }).collect();
    String::from_utf16(&units).expect("valid BMP")
}

fn coreprop_validate_raw_rels(raw_rels: Vec<u8>, core_modified: &str) -> Report {
    let mut d = Doc::minimal();
    d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified(core_modified));
    d.set("_rels/.rels", raw_rels);
    validate(&d)
}

#[test]
fn coreprop_r9_low_restored_at_zero_report_controls() {
    // Delta round 7 Finding 6 (Low): restore the dropped report-level controls (`\0<1/>`,
    // `\0<\0a\0<r/>`, and NUL before an actual Relationships DOCTYPE and body — giving 58 checks
    // at 1/2 UTF-8 BOMs vs 56 at 0 BOMs on `_rels/.rels`) with their expected splits under the cut.
    // (The restored NUL prolog & DOCTYPE rows run inside `coreprop_full_nine_variant_matrix_sweep_under_scope_cut`.)
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");
    let nul_dt_rels = format!("\0<!DOCTYPE Relationships>{}", coreprop_two_rels_xml()).into_bytes();

    for (label, payload, expect_doctype_at_bom1, expect_truncated_at_0) in [
        ("restored NUL+<1/>", &b"\0<1/>"[..], false, true),
        ("restored NUL+<+NUL+a+NUL+<r/>", b"\0<\0a\0<r/>", false, true),
        ("restored NUL<!DOCTYPE Relationships...>", nul_dt_rels.as_slice(), true, false),
    ] {
        for (part_label, part_name, run) in [
            ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
            ("rels", "_rels/.rels", &make_rels as &dyn Fn(Vec<u8>) -> Report),
        ] {
            let r0 = run(payload.to_vec());
            let r1 = run([UTF8_BOM, payload].concat());
            let r2 = run([UTF8_BOM, UTF8_BOM, payload].concat());
            assert_eq!(r0.verdict, Verdict::Fail, "Low {part_label} {label} bom=0");
            assert!(!r0.checks_run.contains(&"COREPROP-TIMESTAMP"), "Low {part_label} {label} bom=0");
            assert!(!has(&r0, "XML-INVALID-CHAR"), "Low {part_label} {label} bom=0 loses U+0000");
            assert!(!has(&r0, "XML-DOCTYPE"), "Low {part_label} {label} bom=0 loses XML-DOCTYPE");
            let m0 = assert_finding(&r0, "XML-MALFORMED", Some(part_name));
            let expected_msg = if expect_truncated_at_0 { "truncated unit" } else { "tag not closed" };
            assert!(m0.message.contains(expected_msg), "Low {part_label} {label}: {}", m0.message);
            assert_finding(&r1, "XML-INVALID-CHAR", Some(part_name));
            assert_eq!(has(&r1, "XML-DOCTYPE"), expect_doctype_at_bom1);
            assert_reports_grade_identically(&format!("Low {part_label} {label} bom1 vs bom2"), &r2, &r1);
            assert_eq!(r2.checks_run, r1.checks_run);
        }
    }

    // Actual Relationships DOCTYPE and body control on `_rels/.rels`: 58 checks (incl.
    // ID-COMMENT-REF and REF-NOTE) at 1/2 UTF-8 BOMs vs 56 checks at 0 BOMs.
    let r0 = make_rels(nul_dt_rels.clone());
    let r1 = make_rels([UTF8_BOM, nul_dt_rels.as_slice()].concat());
    assert_eq!(r1.checks_run.len(), 58, "restored rels DOCTYPE control keeps 58 checks at bom=1/2");
    assert!(r1.checks_run.contains(&"ID-COMMENT-REF") && r1.checks_run.contains(&"REF-NOTE"));
    assert_eq!(r0.checks_run.len(), 56, "restored rels DOCTYPE control drops to 56 checks at bom=0");
    assert!(!r0.checks_run.contains(&"ID-COMMENT-REF") && !r0.checks_run.contains(&"REF-NOTE"));
}

fn assert_raw_fallback_active_split(
    tag_prefix: &str,
    logical: &str,
    target_enc: &str,
    plain: &Report,
    expect_pass_unmarked: bool,
    run: &dyn Fn(Vec<u8>) -> Report,
) {
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(logical, bom_count) {
            let rep = run(bytes.clone());
            let tag = format!("{tag_prefix} ({enc}, bom={bom_count})");
            if bom_count == 0 && enc == target_enc {
                assert_eq!(rep.checks_run.len(), 59, "{tag}");
                assert!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}");
                if expect_pass_unmarked {
                    assert_eq!(rep.verdict, Verdict::Pass, "{tag}: {rep:?}");
                    assert!(rep.findings.is_empty(), "{tag}: {:?}", rep.findings);
                    assert!(rep.coverage_notes.is_empty(), "{tag}: {:?}", rep.coverage_notes);
                } else {
                    assert_eq!(rep.verdict, Verdict::Fail, "{tag}: {rep:?}");
                    let ts = assert_finding(&rep, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
                    assert_eq!((ts.severity, ts.evidence), (Severity::Error, Evidence::Observed));
                }
                for extra in 1..=2 {
                    let ctrl = run([UTF8_BOM.repeat(extra), bytes.clone()].concat());
                    assert_reports_grade_identically(&format!("{tag} vs raw utf8+{extra}"), &rep, &ctrl);
                    assert_eq!(rep.checks_run, ctrl.checks_run);
                }
            } else if bom_count == 0 && enc != "utf8" {
                assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, run);
            } else {
                assert_reports_grade_identically(&tag, &rep, plain);
                assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run");
            }
        }
    }
}

#[test]
fn coreprop_r9_m1_raw_fallback_pass_readings() {
    // Delta round 7 Finding 1 (M1): raw UTF-8 fallback can select a valid UTF-8 document and Pass
    // with COREPROP-TIMESTAMP run (or observe COREPROP-TIMESTAMP on rels + garbage core) at 0
    // UTF-16 BOMs, while marked 1/2-BOM UTF-16 and UTF-8 Fail.
    let make_rels_clean = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "2026-12-02T15:04:05Z");
    let make_rels_bad = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");

    // 1. Clean 304-byte U+2020-led logical core string (neither `<` nor `&` in logical view).
    let core_raw = format!("  {} ", coreprop_bare_body("2026-12-02T15:04:05Z")).into_bytes();
    assert_eq!(core_raw.len(), 304);
    for (target_enc, is_le) in [("utf16le", true), ("utf16be", false)] {
        let logical = coreprop_bytes_as_utf16_logical(&core_raw, is_le);
        assert!(logical.starts_with('\u{2020}') && !logical.contains('<') && !logical.contains('&'));
        let plain = coreprop_validate_raw_core(logical.as_bytes().to_vec());
        assert_eq!((plain.verdict, plain.checks_run.len(), plain.coverage_notes.len()), (Verdict::Fail, 58, 1));
        assert!(assert_finding(&plain, "XML-MALFORMED", Some("docProps/core.xml")).message.contains("text before the document element"));
        assert_raw_fallback_active_split(&format!("M1 core {target_enc}"), &logical, target_enc, &plain, true, &coreprop_validate_raw_core);
    }

    // 2. 390-byte two-relationship U+2020-led string (clean core -> Pass 59 vs Fail 56;
    //    `garbage` core -> Observed COREPROP-TIMESTAMP 59 vs withheld 56).
    let rels_raw = format!("  {} ", coreprop_two_rels_xml()).into_bytes();
    assert_eq!(rels_raw.len(), 390);
    for (target_enc, is_le) in [("utf16le", true), ("utf16be", false)] {
        let logical = coreprop_bytes_as_utf16_logical(&rels_raw, is_le);
        assert!(logical.starts_with('\u{2020}') && !logical.contains('<') && !logical.contains('&'));
        for (mode, run, expect_pass) in [
            ("clean-core", &make_rels_clean as &dyn Fn(Vec<u8>) -> Report, true),
            ("garbage-core", &make_rels_bad as &dyn Fn(Vec<u8>) -> Report, false),
        ] {
            let plain = run(logical.as_bytes().to_vec());
            assert_eq!((plain.verdict, plain.checks_run.len()), (Verdict::Fail, 56));
            assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
            assert_finding(&plain, "PKG-NO-MAIN", None);
            assert_finding(&plain, "XML-MALFORMED", Some("_rels/.rels"));
            assert_raw_fallback_active_split(&format!("M1 rels {mode} {target_enc}"), &logical, target_enc, &plain, expect_pass, run);
        }
    }
}

#[test]
fn coreprop_r9_m1_raw_fallback_decl_incomplete_readings() {
    // Delta round 7 Finding 1 (M1): raw UTF-8 fallback also reaches a logical string WITH markup
    // — prefixing UTF-16 `<!DOCTYPE r>` + body with the 46 ASCII bytes of an unsupported UTF-8 XML
    // declaration yields `Incomplete` with no findings in that unmarked order vs `Fail` with
    // `XML-DOCTYPE` and `XML-MALFORMED` in the seven explicit/UTF-8 forms.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels_clean = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "2026-12-02T15:04:05Z");
    let unsup_prefix = br#"<?xml version="1.0" encoding="windows-1252"?> "#;
    assert_eq!(unsup_prefix.len(), 46);
    let clean_core = coreprop_bare_body("2026-12-02T15:04:05Z");
    let rels_two = coreprop_two_rels_xml();

    for (part_label, part_name, body, run) in [
        ("core", "docProps/core.xml", format!("<!DOCTYPE r>{clean_core}"), &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
        ("rels", "_rels/.rels", format!("<!DOCTYPE r>{rels_two}"), &make_rels_clean as &dyn Fn(Vec<u8>) -> Report),
    ] {
        for (target_enc, is_le) in [("utf16le", true), ("utf16be", false)] {
            let mut combined = unsup_prefix.to_vec();
            combined.extend(body.encode_utf16().flat_map(|u| if is_le { u.to_le_bytes() } else { u.to_be_bytes() }));
            let logical = coreprop_bytes_as_utf16_logical(&combined, is_le);
            assert!(logical.contains("<!DOCTYPE r>"));
            let plain = run(logical.as_bytes().to_vec());
            assert_eq!(plain.verdict, Verdict::Fail);
            assert_finding(&plain, "XML-DOCTYPE", Some(part_name));
            assert_finding(&plain, "XML-MALFORMED", Some(part_name));
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(&logical, bom_count) {
                    let rep = run(bytes.clone());
                    let tag = format!("M1 decl {part_label} {target_enc} ({enc}, bom={bom_count})");
                    if bom_count == 0 && enc == target_enc {
                        assert_eq!(rep.verdict, Verdict::Incomplete, "{tag}: {rep:?}");
                        assert!(rep.findings.is_empty(), "{tag}: {:?}", rep.findings);
                        assert!(rep.coverage_notes.iter().any(|n| n.contains("windows-1252")));
                        for extra in 1..=2 {
                            let ctrl = run([UTF8_BOM.repeat(extra), bytes.clone()].concat());
                            assert_reports_grade_identically(&format!("{tag} vs raw utf8+{extra}"), &rep, &ctrl);
                            assert_eq!(rep.checks_run, ctrl.checks_run);
                        }
                    } else if bom_count == 0 && enc != "utf8" {
                        assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, run);
                    } else {
                        assert_reports_grade_identically(&tag, &rep, &plain);
                        assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run");
                    }
                }
            }
        }
    }
}

fn assert_signature_pass_outcome(tag: &str, rep: &Report, expect_pass: bool) {
    assert_eq!(rep.checks_run.len(), 59, "{tag}");
    assert!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}");
    if expect_pass {
        assert_eq!(rep.verdict, Verdict::Pass, "{tag}: {rep:?}");
        assert!(rep.findings.is_empty(), "{tag}: {:?}", rep.findings);
        assert!(rep.coverage_notes.is_empty(), "{tag}: {:?}", rep.coverage_notes);
    } else {
        assert_eq!(rep.verdict, Verdict::Fail, "{tag}: {rep:?}");
        let ts = assert_finding(rep, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((ts.severity, ts.evidence), (Severity::Error, Evidence::Observed));
    }
}

#[test]
fn coreprop_r9_m2_efbbbf_signature_driven_pass() {
    // Delta round 7 Finding 2 (M2): prepending `EF BB BF` to the unmodified 301-byte clean core
    // body (or 387-byte two-relationship body) selects UTF-8 in the matching unmarked UTF-16 order
    // (BE `U+EFBB U+BF3C...` / LE `U+BBEF U+3CBF...`) and Passes with 59 checks (or observes
    // COREPROP-TIMESTAMP on rels + garbage core), while marked 1/2-BOM UTF-16 and UTF-8 Fail.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels_clean = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "2026-12-02T15:04:05Z");
    let make_rels_bad = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");
    let clean_core = coreprop_bare_body("2026-12-02T15:04:05Z");
    let rels_two = coreprop_two_rels_xml();
    assert_eq!((clean_core.len(), rels_two.len()), (301, 387));

    for (label, body_bytes, expect_marked_checks, run, expect_pass) in [
        ("core", clean_core.as_bytes(), 58usize, &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report, true),
        ("rels-clean", rels_two.as_bytes(), 56, &make_rels_clean as &dyn Fn(Vec<u8>) -> Report, true),
        ("rels-bad", rels_two.as_bytes(), 56, &make_rels_bad as &dyn Fn(Vec<u8>) -> Report, false),
    ] {
        let raw = [UTF8_BOM, body_bytes].concat();
        for (target_enc, is_le, expected_prefix) in [("utf16be", false, "\u{EFBB}\u{BF3C}"), ("utf16le", true, "\u{BBEF}\u{3CBF}")] {
            let logical = coreprop_bytes_as_utf16_logical(&raw, is_le);
            assert!(logical.starts_with(expected_prefix));
            let plain = run(logical.as_bytes().to_vec());
            assert_eq!((plain.verdict, plain.checks_run.len()), (Verdict::Fail, expect_marked_checks));
            assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(&logical, bom_count).into_iter().filter(|(e, _)| *e == target_enc || *e == "utf8") {
                    let rep = run(bytes);
                    let tag = format!("M2 EFBBBF {label} {target_enc} ({enc}, bom={bom_count})");
                    if bom_count == 0 && enc == target_enc {
                        assert_signature_pass_outcome(&tag, &rep, expect_pass);
                    } else {
                        assert_reports_grade_identically(&tag, &rep, &plain);
                        assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run");
                    }
                }
            }
        }
    }
}

#[test]
fn coreprop_r9_m2_fffe_swapped_signature_driven_pass() {
    // Delta round 7 Finding 2 (M2): `U+FFFE` followed by the byte-swapped clean body of F4(b)
    // carries an opposite-order UTF-16 BOM in both unmarked UTF-16 orders and Passes with 59
    // checks (or observes COREPROP-TIMESTAMP on rels + garbage core), while all 7 explicit/UTF-8
    // forms include `U+FFFE` and Fail.
    let make_rels_clean = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "2026-12-02T15:04:05Z");
    let make_rels_bad = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");
    let clean_core = coreprop_bare_body("2026-12-02T15:04:05Z");
    let rels_two = coreprop_two_rels_xml();

    for (label, part_name, body, expect_marked_checks, run, expect_pass) in [
        ("core", "docProps/core.xml", clean_core.as_str(), 58usize, &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report, true),
        ("rels-clean", "_rels/.rels", rels_two.as_str(), 56, &make_rels_clean as &dyn Fn(Vec<u8>) -> Report, true),
        ("rels-bad", "_rels/.rels", rels_two.as_str(), 56, &make_rels_bad as &dyn Fn(Vec<u8>) -> Report, false),
    ] {
        let swapped_units: Vec<u16> = body.encode_utf16().map(u16::swap_bytes).collect();
        let logical = format!("\u{FFFE}{}", String::from_utf16(&swapped_units).expect("valid BMP"));
        let plain = run(logical.as_bytes().to_vec());
        assert_eq!((plain.verdict, plain.checks_run.len()), (Verdict::Fail, expect_marked_checks));
        assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
        assert!(assert_finding(&plain, "XML-INVALID-CHAR", Some(part_name)).message.contains("U+FFFE"));
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&logical, bom_count) {
                let rep = run(bytes);
                let tag = format!("M2 FFFE+swapped {label} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc != "utf8" {
                    assert_signature_pass_outcome(&tag, &rep, expect_pass);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run");
                }
            }
        }
    }
}

#[test]
fn coreprop_r9_m3_at_zero_rels_and_prefix_losses() {
    // Delta round 7 Finding 3 (m3): leading-NUL rels parts also lose independent findings
    // (`REL-DUP-ID`, `REL-DANGLING`) and `ID-COMMENT-REF` / `REF-NOTE` (`58 -> 56`, notes
    // `1 -> 3`); `b"<\0p:x/> "` loses `XML-UNDECLARED-PREFIX` and `U+0000` on both parts;
    // `b"<\0\0\0"` still retains decoded `U+0000`.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");
    let rels_two = coreprop_two_rels_xml();

    let dup_rels = format!("\0{}", rels_two.replacen("rId2", "rId1", 1)).into_bytes();
    let dangling_rels = format!("\0{}", rels_two.replacen("docProps/core.xml", "no.xml", 1)).into_bytes();
    assert_eq!((dup_rels.len(), dangling_rels.len()), (388, 377));
    for (label, payload, lost_rule, expected_bom0_msg) in [
        ("dup-id", dup_rels.as_slice(), "REL-DUP-ID", "tag not closed"),
        ("missing-target", dangling_rels.as_slice(), "REL-DANGLING", "truncated unit"),
    ] {
        let r0 = make_rels(payload.to_vec());
        let r1 = make_rels([UTF8_BOM, payload].concat());
        let r2 = make_rels([UTF8_BOM, UTF8_BOM, payload].concat());
        assert_eq!((r1.verdict, r1.checks_run.len(), r1.coverage_notes.len()), (Verdict::Fail, 58, 1));
        assert_finding(&r1, lost_rule, Some("_rels/.rels"));
        assert_finding(&r1, "XML-INVALID-CHAR", Some("_rels/.rels"));
        assert_finding(&r1, "XML-MALFORMED", Some("_rels/.rels"));
        assert!(r1.checks_run.contains(&"ID-COMMENT-REF") && r1.checks_run.contains(&"REF-NOTE"));
        assert_reports_grade_identically(&format!("m3 {label} bom1 vs bom2"), &r2, &r1);
        assert_eq!(r2.checks_run, r1.checks_run);

        assert_eq!((r0.verdict, r0.findings.len(), r0.checks_run.len(), r0.coverage_notes.len()), (Verdict::Fail, 1, 56, 3));
        assert!(!has(&r0, lost_rule) && !has(&r0, "XML-INVALID-CHAR"));
        assert!(assert_finding(&r0, "XML-MALFORMED", Some("_rels/.rels")).message.contains(expected_bom0_msg));
        assert!(!r0.checks_run.contains(&"ID-COMMENT-REF") && !r0.checks_run.contains(&"REF-NOTE"));
    }

    for (part_label, part_name, run) in [
        ("core", "docProps/core.xml", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
        ("rels", "_rels/.rels", &make_rels as &dyn Fn(Vec<u8>) -> Report),
    ] {
        let p_raw = b"<\0p:x/> ";
        let p0 = run(p_raw.to_vec());
        let p1 = run([UTF8_BOM, p_raw].concat());
        let p2 = run([UTF8_BOM, UTF8_BOM, p_raw].concat());
        assert_finding(&p1, "XML-UNDECLARED-PREFIX", Some(part_name));
        assert_finding(&p1, "XML-INVALID-CHAR", Some(part_name));
        assert_reports_grade_identically(&format!("m3 <0p:x/> {part_label} bom1 vs bom2"), &p2, &p1);
        assert_eq!(p2.checks_run, p1.checks_run);
        assert!(!has(&p0, "XML-UNDECLARED-PREFIX") && !has(&p0, "XML-INVALID-CHAR"));
        assert!(assert_finding(&p0, "XML-MALFORMED", Some(part_name)).message.contains("tag not closed"));

        let n0 = run(b"<\0\0\0".to_vec());
        assert_eq!(n0.verdict, Verdict::Fail);
        assert!(assert_finding(&n0, "XML-INVALID-CHAR", Some(part_name)).message.contains("U+0000"));
        assert!(assert_finding(&n0, "XML-MALFORMED", Some(part_name)).message.contains("tag not closed"));
    }
}

#[test]
fn coreprop_r9_m3_decl_preempts_odd_length_truncation() {
    // Delta round 7 Finding 3 (m3): odd-length unmarked UTF-16LE/BE with an unsupported XML
    // declaration + trailing byte `0x78` (99 bytes) is preempted by declaration handling to
    // `Verdict::Incomplete` (no findings, 2 core / 4 rels notes), while 1/2 UTF-8 BOM controls Fail.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");
    let unsup = r#"<?xml version="1.0" encoding="windows-1252"?><r/>"#;
    for (enc_label, mut raw) in [
        ("LE+0x78", unsup.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>()),
        ("BE+0x78", unsup.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>()),
    ] {
        raw.push(0x78);
        assert_eq!(raw.len(), 99);
        for (part_label, expected_notes, run) in
            [("core", 2usize, &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report), ("rels", 4usize, &make_rels as &dyn Fn(Vec<u8>) -> Report)]
        {
            let r0 = run(raw.clone());
            assert_eq!(r0.verdict, Verdict::Incomplete, "m3 decl-preempt {part_label} {enc_label}: {r0:?}");
            assert!(r0.findings.is_empty(), "m3 decl-preempt {part_label} {enc_label}: {:?}", r0.findings);
            assert_eq!(r0.coverage_notes.len(), expected_notes, "m3 decl-preempt {part_label} {enc_label} notes: {:?}", r0.coverage_notes);
            assert!(r0.coverage_notes.iter().any(|n| n.contains("windows-1252")));
            for extra in 1..=2 {
                let ctrl = run([UTF8_BOM.repeat(extra), raw.clone()].concat());
                assert_eq!(ctrl.verdict, Verdict::Fail, "m3 decl-preempt ctrl {part_label} {enc_label} +{extra}");
            }
        }
    }
}

fn coreprop_strict_two_rels_xml() -> String {
    const REL_STRICT_OFFICE_DOC: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";
    format!(
        concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="{REL_STRICT}" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        ),
        REL_STRICT = REL_STRICT_OFFICE_DOC,
        REL_CORE_PROPS = REL_CORE_PROPS,
    )
}

#[test]
fn coreprop_r10_m1_strict_profile_preempts_leading_whitespace_and_no_markup() {
    // Delta round 8 Finding 1 (M1): the profile gate in `check_document` runs before `check_xml`,
    // so leading XML whitespace and two-view no-markup parts do NOT guarantee Fail or XML
    // findings when a Strict-profile context preempts XML checks.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let strict_rels = coreprop_strict_two_rels_xml();
    assert_eq!(strict_rels.len(), 375);

    let validate_strict_pkg_core = |raw_core: Vec<u8>| {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, raw_core);
        d.set("_rels/.rels", strict_rels.as_bytes().to_vec());
        validate(&d)
    };
    let assert_strict_incomplete = |tag: &str, rep: &Report| {
        assert_eq!(rep.verdict, Verdict::Incomplete, "{tag}: {rep:?}");
        assert_eq!(rep.checks_run.len(), 6, "{tag} checks: {:?}", rep.checks_run);
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}: {:?}", rep.checks_run);
        assert!(rep.findings.is_empty(), "{tag}: {:?}", rep.findings);
        assert_eq!(rep.coverage_notes.len(), 1, "{tag} notes: {:?}", rep.coverage_notes);
        assert!(rep.coverage_notes[0].contains("Strict OOXML profile is unsupported"), "{tag} note: {:?}", rep.coverage_notes);
    };

    // 1. Strict-profile package context + leading-space clean core (and plain `a` two-view
    //    no-markup core): unmarked LE/BE (and all other variants) return Incomplete, 6 checks,
    //    no findings, 1 Strict-profile note, with COREPROP-TIMESTAMP withheld.
    let spaced_core = format!(" {}", coreprop_bare_body("2026-12-02T15:04:05Z"));
    for (label, payload) in [("leading-space core", spaced_core.as_str()), ("plain 'a' core", "a")] {
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(payload, bom_count) {
                let rep = validate_strict_pkg_core(bytes);
                assert_strict_incomplete(&format!("M1 {label} ({enc}, bom={bom_count})"), &rep);
            }
        }
    }

    // 2. Varying ONLY `_rels/.rels` (clean core untouched): prefixing the 375-byte ASCII Strict
    //    two-relationship body with `20 00` (LE) or `00 20` (BE) plus one trailing ASCII space
    //    gives 378 bytes whose first UTF-16 unit in that order is `U+0020`. In the matching
    //    unmarked UTF-16 order (and both raw 1/2-BOM UTF-8 controls), `parse_opc_children` still
    //    delivers the Strict officeDocument declaration despite literal NUL, returning Incomplete
    //    (6 checks, 0 findings, 1 Strict-profile note, timestamp withheld), whereas all 7
    //    explicit/UTF-8 forms Fail with 56 checks.
    let make_rels_clean = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "2026-12-02T15:04:05Z");
    for (target_enc, is_le, prefix) in [("utf16le", true, [0x20u8, 0x00]), ("utf16be", false, [0x00u8, 0x20])] {
        let mut raw = Vec::with_capacity(strict_rels.len() + 3);
        raw.extend_from_slice(&prefix);
        raw.extend_from_slice(strict_rels.as_bytes());
        raw.push(b' ');
        assert_eq!(raw.len(), 378);
        let logical = coreprop_bytes_as_utf16_logical(&raw, is_le);
        assert!(logical.starts_with(' '), "first logical unit must be U+0020");

        let plain = make_rels_clean(logical.as_bytes().to_vec());
        assert_eq!((plain.verdict, plain.checks_run.len()), (Verdict::Fail, 56));
        assert!(!plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
        assert_finding(&plain, "PKG-NO-MAIN", None);
        assert_finding(&plain, "XML-MALFORMED", Some("_rels/.rels"));

        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(&logical, bom_count) {
                let rep = make_rels_clean(bytes.clone());
                let tag = format!("M1 strict-rels-only {target_enc} ({enc}, bom={bom_count})");
                if bom_count == 0 && enc == target_enc {
                    assert_strict_incomplete(&tag, &rep);
                    for extra in 1..=2 {
                        let ctrl = make_rels_clean([UTF8_BOM.repeat(extra), bytes.clone()].concat());
                        assert_reports_grade_identically(&format!("{tag} vs raw utf8+{extra}"), &rep, &ctrl);
                        assert_eq!(rep.checks_run, ctrl.checks_run);
                    }
                } else if bom_count == 0 && enc != "utf8" {
                    assert_bomless_non_at_zero_fallback(&tag, &bytes, &rep, &make_rels_clean);
                } else {
                    assert_reports_grade_identically(&tag, &rep, &plain);
                    assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run");
                }
            }
        }
    }
}

#[test]
fn coreprop_r10_m2_two_view_no_markup_part_scoping() {
    // Delta round 8 Finding 2 (M2): the two-view zero-work condition bounds derived counters to 0,
    // but Verdict::Fail and withholding COREPROP-TIMESTAMP depend on part scope. Keeping a clean
    // selected core and valid two-relationship `_rels/.rels`, lone U+4141 (raw LE/BE `41 41`, no
    // `<` or `&` in either view) in an unreferenced `extra.xml` Passes all 9 variants with 59
    // checks including COREPROP-TIMESTAMP, 1 XML-MALFORMED Warning and 0 notes; in
    // `word/_rels/document.xml.rels`, all 9 variants return Incomplete with 59 checks including
    // COREPROP-TIMESTAMP.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let payload = "\u{4141}";
    let base_doc = || {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("2026-12-02T15:04:05Z"));
        d.set("_rels/.rels", coreprop_two_rels_xml().into_bytes());
        d
    };

    // Placement A: unreferenced `extra.xml`.
    let run_extra = |raw: Vec<u8>| {
        let mut d = base_doc();
        d.set("extra.xml", raw);
        validate(&d)
    };
    let extra_plain = run_extra(payload.as_bytes().to_vec());
    assert_eq!(extra_plain.verdict, Verdict::Pass, "M2 extra plain: {extra_plain:?}");
    assert_eq!(extra_plain.checks_run.len(), 59, "M2 extra checks: {:?}", extra_plain.checks_run);
    assert!(extra_plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(extra_plain.findings.len(), 1, "M2 extra findings: {:?}", extra_plain.findings);
    let extra_f = assert_finding(&extra_plain, "XML-MALFORMED", Some("extra.xml"));
    assert_eq!((extra_f.severity, extra_f.evidence), (Severity::Warning, Evidence::Observed));
    assert!(extra_plain.coverage_notes.is_empty(), "M2 extra notes: {:?}", extra_plain.coverage_notes);
    for bom_count in 0..=3 {
        for (enc, bytes) in coreprop_encode_variants(payload, bom_count) {
            let rep = run_extra(bytes.clone());
            let tag = format!("M2 extra.xml ({enc}, bom={bom_count})");
            assert_reports_grade_identically(&tag, &rep, &extra_plain);
            assert_eq!(rep.checks_run, extra_plain.checks_run, "{tag} checks_run");
            if bom_count == 0 && enc != "utf8" {
                for extra in 1..=2 {
                    let ctrl = run_extra([UTF8_BOM.repeat(extra), bytes.clone()].concat());
                    assert_reports_grade_identically(&format!("{tag} vs raw+{extra}"), &rep, &ctrl);
                    assert_eq!(rep.checks_run, ctrl.checks_run);
                }
            }
        }
    }

    // Placement B: `word/_rels/document.xml.rels`.
    let run_doc_rels = |raw: Vec<u8>| {
        let mut d = base_doc();
        d.set("word/_rels/document.xml.rels", raw);
        validate(&d)
    };
    let rels_plain = run_doc_rels(payload.as_bytes().to_vec());
    assert_eq!(rels_plain.verdict, Verdict::Incomplete, "M2 doc.rels plain: {rels_plain:?}");
    assert_eq!(rels_plain.checks_run.len(), 59, "M2 doc.rels checks: {:?}", rels_plain.checks_run);
    assert!(rels_plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(rels_plain.findings.len(), 1, "M2 doc.rels findings: {:?}", rels_plain.findings);
    let rels_f = assert_finding(&rels_plain, "XML-MALFORMED", Some("word/_rels/document.xml.rels"));
    assert_eq!(rels_f.severity, Severity::Warning);
    assert!(!rels_plain.coverage_notes.is_empty(), "M2 doc.rels notes: {:?}", rels_plain.coverage_notes);
    assert_eq!(rels_plain.coverage_notes.len(), 1, "M2 doc.rels note count: {:?}", rels_plain.coverage_notes);
    assert!(
        rels_plain.coverage_notes[0].contains("reachability of word/_rels/document.xml.rels is not established"),
        "{:?}",
        rels_plain.coverage_notes
    );
    for bom_count in 0..=3 {
        for (enc, bytes) in coreprop_encode_variants(payload, bom_count) {
            let rep = run_doc_rels(bytes.clone());
            let tag = format!("M2 doc.rels ({enc}, bom={bom_count})");
            assert_reports_grade_identically(&tag, &rep, &rels_plain);
            assert_eq!(rep.checks_run, rels_plain.checks_run, "{tag} checks_run");
            if bom_count == 0 && enc != "utf8" {
                for extra in 1..=2 {
                    let ctrl = run_doc_rels([UTF8_BOM.repeat(extra), bytes.clone()].concat());
                    assert_reports_grade_identically(&format!("{tag} vs raw+{extra}"), &rep, &ctrl);
                    assert_eq!(rep.checks_run, ctrl.checks_run);
                }
            }
        }
    }
}

#[test]
fn coreprop_r10_m3_per_part_byte_limit_splits_utf16_boms() {
    // Delta round 8 Finding 3 (M3): the archive loader charges uncompressed wire bytes against
    // `Limits::default().part_bytes` (256 MiB = 268,435,456 bytes) before the reader discounts any
    // BOM. At exactly 134,217,728 characters (128 MiB UTF-8) of an aligned-at-0 clean ASCII core
    // padded with XML spaces, unmarked UTF-16LE is 268,435,456 bytes and Passes (59 checks,
    // COREPROP-TIMESTAMP run), while 1-BOM (268,435,458 bytes) and 2-BOM (268,435,460 bytes)
    // UTF-16LE exceed the per-part limit and return Incomplete (58 checks, COREPROP-TIMESTAMP
    // withheld, 2 coverage notes).
    const TARGET_CHARS: usize = 128 << 20; // 134,217,728 characters -> 268,435,456 UTF-16 bytes
    let core_ascii = coreprop_bare_body("2026-12-02T15:04:05Z");
    assert_eq!(core_ascii.len(), 301);
    let pad_chars = TARGET_CHARS - core_ascii.len();
    let base = {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, Vec::new());
        d.set("_rels/.rels", coreprop_two_rels_xml().into_bytes());
        d
    };
    let space_chunk_le: Vec<u8> = std::iter::repeat_n([b' ', 0x00u8], 32_768).flatten().collect();
    let space_chunk_be: Vec<u8> = std::iter::repeat_n([0x00u8, b' '], 32_768).flatten().collect();

    let build_sized_zip = |is_le: bool, bom_count: usize| -> (Vec<u8>, u64) {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let bom = if is_le { [0xFFu8, 0xFE] } else { [0xFEu8, 0xFF] };
        let space_chunk = if is_le { space_chunk_le.as_slice() } else { space_chunk_be.as_slice() };
        let mut written_core_bytes = 0u64;
        for (name, bytes) in &base.entries {
            w.start_file(name.as_str(), opts).expect("start file");
            if name == "docProps/core.xml" {
                for _ in 0..bom_count {
                    w.write_all(&bom).expect("write bom");
                    written_core_bytes += 2;
                }
                for b in core_ascii.bytes() {
                    let pair = if is_le { [b, 0x00] } else { [0x00, b] };
                    w.write_all(&pair).expect("write core unit");
                    written_core_bytes += 2;
                }
                let mut remaining = pad_chars;
                while remaining > 0 {
                    let batch = remaining.min(32_768);
                    w.write_all(&space_chunk[..batch * 2]).expect("write spaces");
                    written_core_bytes += (batch * 2) as u64;
                    remaining -= batch;
                }
            } else {
                w.write_all(bytes).expect("write part");
            }
        }
        (w.finish().expect("finish zip").into_inner(), written_core_bytes)
    };

    for (enc_label, is_le) in [("utf16le", true), ("utf16be", false)] {
        for (bom_count, expected_bytes, expected_verdict, expected_checks, expected_ts, expected_notes) in [
            (0usize, 268_435_456u64, Verdict::Pass, 59usize, true, 0usize),
            (1, 268_435_458, Verdict::Incomplete, 58, false, 2),
            (2, 268_435_460, Verdict::Incomplete, 58, false, 2),
        ] {
            let (zip_bytes, uncompressed_len) = build_sized_zip(is_le, bom_count);
            assert_eq!(uncompressed_len, expected_bytes, "M3 {enc_label} bom={bom_count} uncompressed bytes");
            let rep = validate_bytes(&zip_bytes);
            assert_eq!(rep.verdict, expected_verdict, "M3 {enc_label} bom={bom_count}: {rep:?}");
            assert_eq!(rep.checks_run.len(), expected_checks, "M3 {enc_label} bom={bom_count} checks: {:?}", rep.checks_run);
            assert_eq!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"), expected_ts, "M3 {enc_label} bom={bom_count}");
            assert!(rep.findings.is_empty(), "M3 {enc_label} bom={bom_count} findings: {:?}", rep.findings);
            assert_eq!(rep.coverage_notes.len(), expected_notes, "M3 {enc_label} bom={bom_count} notes: {:?}", rep.coverage_notes);
            if bom_count > 0 {
                assert!(
                    rep.coverage_notes.iter().any(|n| n.contains("268435456-byte per-part limit")),
                    "M3 {enc_label} bom={bom_count}: {:?}",
                    rep.coverage_notes
                );
                assert!(
                    rep.coverage_notes.iter().any(|n| n.contains("docProps/core.xml") && n.contains("could not be decoded")),
                    "M3 {enc_label} bom={bom_count}: {:?}",
                    rep.coverage_notes
                );
            }
        }
    }
}

fn sorted_finding_rules(rep: &Report) -> Vec<&'static str> {
    let mut r: Vec<_> = rep.findings.iter().map(|f| f.rule).collect();
    r.sort_unstable();
    r
}

fn assert_at_zero_pair(
    label: &str,
    payload: &[u8],
    bom0_core: &[&str],
    bom0_rels: &[&str],
    marked_core: &[&str],
    marked_rels: &[&str],
    marked_rels_meta: (usize, usize, bool),
) {
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");
    assert_eq!(sorted_finding_rules(&coreprop_validate_raw_core(payload.to_vec())), bom0_core, "{label} core bom=0");
    let r0 = make_rels(payload.to_vec());
    assert_eq!(sorted_finding_rules(&r0), bom0_rels, "{label} rels bom=0");
    assert_eq!((r0.checks_run.len(), r0.coverage_notes.len()), (56, 3), "{label} rels bom=0");
    for bom_count in 1..=2 {
        let prefix = UTF8_BOM.repeat(bom_count);
        assert_eq!(
            sorted_finding_rules(&coreprop_validate_raw_core([prefix.as_slice(), payload].concat())),
            marked_core,
            "{label} core bom={bom_count}"
        );
        let r = make_rels([prefix.as_slice(), payload].concat());
        assert_eq!(sorted_finding_rules(&r), marked_rels, "{label} rels bom={bom_count}");
        assert_eq!((r.checks_run.len(), r.coverage_notes.len()), (marked_rels_meta.0, marked_rels_meta.1), "{label} rels meta bom={bom_count}");
        assert_eq!(
            r.checks_run.contains(&"ID-COMMENT-REF") && r.checks_run.contains(&"REF-NOTE"),
            marked_rels_meta.2,
            "{label} rels joins bom={bom_count}"
        );
    }
}

#[test]
fn coreprop_r10_f4_at_zero_exact_finding_sets() {
    // Delta round 8 Finding 4: pin exact 0-BOM and 1/2-UTF-8-BOM finding sets, check counts,
    // and note counts for the at-0 table examples.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels_bad = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");

    assert_at_zero_pair(
        "<0",
        b"<\0",
        &["XML-MALFORMED"],
        &["XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        (56, 3, false),
    );
    assert_at_zero_pair(
        "0<",
        b"\0<",
        &["XML-MALFORMED"],
        &["XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        (56, 3, false),
    );
    assert_at_zero_pair(
        "<0r/>",
        b"<\0r/>",
        &["XML-MALFORMED"],
        &["XML-MALFORMED"],
        &["XML-INVALID-CHAR"],
        &["PKG-NO-MAIN", "XML-INVALID-CHAR"],
        (58, 1, true),
    );
    assert_at_zero_pair(
        "0<1/>",
        b"\0<1/>",
        &["XML-MALFORMED"],
        &["XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["PKG-NO-MAIN", "XML-INVALID-CHAR", "XML-MALFORMED"],
        (56, 1, false),
    );
    assert_at_zero_pair(
        "0<0a0<r/>",
        b"\0<\0a\0<r/>",
        &["XML-MALFORMED"],
        &["XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["PKG-NO-MAIN", "XML-INVALID-CHAR", "XML-MALFORMED"],
        (56, 1, false),
    );
    assert_at_zero_pair(
        "<0a/>x",
        b"<\0a/>x",
        &["XML-MALFORMED"],
        &["XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["PKG-NO-MAIN", "XML-INVALID-CHAR", "XML-MALFORMED"],
        (56, 1, false),
    );
    assert_at_zero_pair(
        "<0p:x/> ",
        b"<\0p:x/> ",
        &["XML-MALFORMED"],
        &["XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-UNDECLARED-PREFIX"],
        &["XML-INVALID-CHAR", "XML-UNDECLARED-PREFIX"],
        (56, 3, false),
    );
    assert_at_zero_pair(
        "<000",
        b"<\0\0\0",
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        &["XML-INVALID-CHAR", "XML-MALFORMED"],
        (56, 3, false),
    );

    let nul_dt_rels = format!("\0<!DOCTYPE Relationships>{}", coreprop_two_rels_xml()).into_bytes();
    assert_eq!(nul_dt_rels.len(), 412);
    let dt_rels_0 = make_rels_bad(nul_dt_rels.clone());
    assert_eq!(sorted_finding_rules(&dt_rels_0), vec!["XML-MALFORMED"]);
    assert_eq!((dt_rels_0.checks_run.len(), dt_rels_0.coverage_notes.len()), (56, 3));

    let clean_core = coreprop_bare_body("2026-12-02T15:04:05Z");
    let lt_nul_dt_core = format!("<\0!DOCTYPE cp:coreProperties>{clean_core}").into_bytes();
    let nul_dt_core = format!("\0<!DOCTYPE cp:coreProperties>{clean_core}").into_bytes();
    assert_eq!(sorted_finding_rules(&coreprop_validate_raw_core(lt_nul_dt_core.clone())), vec!["XML-MALFORMED"]);
    assert_eq!(sorted_finding_rules(&coreprop_validate_raw_core(nul_dt_core.clone())), vec!["XML-MALFORMED"]);

    let unsup = r#"<?xml version="1.0" encoding="windows-1252"?><r/>"#;
    let mut unsup_le: Vec<u8> = unsup.encode_utf16().flat_map(u16::to_le_bytes).collect();
    unsup_le.push(0x78);
    let mut unsup_be: Vec<u8> = unsup.encode_utf16().flat_map(u16::to_be_bytes).collect();
    unsup_be.push(0x78);

    for bom_count in 1..=2 {
        let prefix = UTF8_BOM.repeat(bom_count);
        let dt_rels_m = make_rels_bad([prefix.as_slice(), &nul_dt_rels].concat());
        assert_eq!(sorted_finding_rules(&dt_rels_m), vec!["XML-DOCTYPE", "XML-INVALID-CHAR", "XML-MALFORMED"]);
        assert_eq!((dt_rels_m.checks_run.len(), dt_rels_m.coverage_notes.len()), (58, 1));
        assert_eq!(
            sorted_finding_rules(&coreprop_validate_raw_core([prefix.as_slice(), &lt_nul_dt_core].concat())),
            vec!["XML-INVALID-CHAR", "XML-MALFORMED"]
        );
        assert_eq!(
            sorted_finding_rules(&coreprop_validate_raw_core([prefix.as_slice(), &nul_dt_core].concat())),
            vec!["XML-DOCTYPE", "XML-INVALID-CHAR", "XML-MALFORMED"]
        );
        for raw in [&unsup_le, &unsup_be] {
            assert_eq!(
                sorted_finding_rules(&coreprop_validate_raw_core([prefix.as_slice(), raw].concat())),
                vec!["XML-INVALID-CHAR", "XML-MALFORMED"]
            );
            assert_eq!(sorted_finding_rules(&make_rels_bad([prefix.as_slice(), raw].concat())), vec!["XML-INVALID-CHAR", "XML-MALFORMED"]);
        }
    }
}

#[test]
fn coreprop_r10_f4_swapped_rels_and_sig_incomplete() {
    // Delta round 8 Finding 4 (swapped valid 387-byte relationships gives 56 checks and
    // PKG-NO-MAIN in the 7 explicit/UTF-8 forms, while both unmarked UTF-16 orders Pass with
    // 59 checks on a clean core) + illustrative signature-preemption Incomplete outcome.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let make_rels_clean = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "2026-12-02T15:04:05Z");

    let rels_two = coreprop_two_rels_xml();
    assert_eq!(rels_two.len(), 387);
    let swapped_units: Vec<u16> = rels_two.encode_utf16().map(u16::swap_bytes).collect();
    let swapped_rels = String::from_utf16(&swapped_units).expect("swapped ASCII units");
    let swapped_plain = make_rels_clean(swapped_rels.as_bytes().to_vec());
    assert_eq!((swapped_plain.verdict, swapped_plain.checks_run.len()), (Verdict::Fail, 56));
    assert!(!swapped_plain.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_finding(&swapped_plain, "PKG-NO-MAIN", None);
    assert_finding(&swapped_plain, "XML-MALFORMED", Some("_rels/.rels"));
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants(&swapped_rels, bom_count) {
            let rep = make_rels_clean(bytes);
            let tag = format!("F4 swapped-rels ({enc}, bom={bom_count})");
            if bom_count == 0 && enc != "utf8" {
                assert_eq!((rep.verdict, rep.checks_run.len()), (Verdict::Pass, 59), "{tag}: {rep:?}");
                assert!(rep.checks_run.contains(&"COREPROP-TIMESTAMP"));
                assert!(rep.findings.is_empty() && rep.coverage_notes.is_empty());
            } else {
                assert_reports_grade_identically(&tag, &rep, &swapped_plain);
                assert_eq!(rep.checks_run, swapped_plain.checks_run, "{tag} checks_run");
            }
        }
    }

    let sig_unsup_raw = [UTF8_BOM, br#"<?xml version="1.0" encoding="windows-1252"?><r/>"#].concat();
    assert_eq!(sig_unsup_raw.len(), 52);
    for (part_label, run) in
        [("core", &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report), ("rels", &make_rels_clean as &dyn Fn(Vec<u8>) -> Report)]
    {
        for (target_enc, is_le) in [("utf16le", true), ("utf16be", false)] {
            let logical = coreprop_bytes_as_utf16_logical(&sig_unsup_raw, is_le);
            let plain = run(logical.as_bytes().to_vec());
            assert_eq!(plain.verdict, Verdict::Fail, "sig-unsup {part_label} {target_enc} plain");
            for bom_count in 0..=2 {
                for (enc, bytes) in coreprop_encode_variants(&logical, bom_count).into_iter().filter(|(e, _)| *e == target_enc || *e == "utf8") {
                    let rep = run(bytes);
                    let tag = format!("sig-unsup {part_label} {target_enc} ({enc}, bom={bom_count})");
                    if bom_count == 0 && enc == target_enc {
                        assert_eq!(rep.verdict, Verdict::Incomplete, "{tag}: {rep:?}");
                        assert!(rep.findings.is_empty(), "{tag}: {:?}", rep.findings);
                        assert!(rep.coverage_notes.iter().any(|n| n.contains("windows-1252")));
                    } else {
                        assert_reports_grade_identically(&tag, &rep, &plain);
                        assert_eq!(rep.checks_run, plain.checks_run, "{tag} checks_run");
                    }
                }
            }
        }
    }
}

#[test]
fn coreprop_r10_f6_note_splits_and_identical_shapes() {
    // Delta round 8 Finding 6: F5 note-count split (`&foo;` has 3 notes throughout and never
    // PKG-NO-MAIN; `&amp;`, `" &amp;"`, `"&amp;&amp;"`, `U+2600`, `U+413C` go 1 -> 3 and drop
    // PKG-NO-MAIN) and additional 9-way identical shapes (`"\0&x;"` on both parts,
    // `"\u{4141}\u{2626}"` on core).
    let make_rels_bad = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");

    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants("&foo;", bom_count) {
            let rep = make_rels_bad(bytes);
            assert!(!has(&rep, "PKG-NO-MAIN"), "F6 &foo; ({enc}, bom={bom_count}) must never emit PKG-NO-MAIN");
            assert_eq!(rep.coverage_notes.len(), 3, "F6 &foo; ({enc}, bom={bom_count}) notes: {:?}", rep.coverage_notes);
        }
    }
    for (label, sample) in [("&amp;", "&amp;"), (" &amp;", " &amp;"), ("&amp;&amp;", "&amp;&amp;"), ("U+2600", "\u{2600}"), ("U+413C", "\u{413C}")] {
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(sample, bom_count) {
                let rep = make_rels_bad(bytes);
                let unmarked_utf16 = bom_count == 0 && enc != "utf8";
                assert_eq!(has(&rep, "PKG-NO-MAIN"), !unmarked_utf16, "F6 {label} ({enc}, bom={bom_count}) PKG-NO-MAIN");
                assert_eq!(rep.coverage_notes.len(), if unmarked_utf16 { 3 } else { 1 }, "F6 {label} ({enc}, bom={bom_count}) notes");
            }
        }
    }
    assert_f5_nine_variant_shape("rels", "0&x;", "\0&x;", 1, false, &make_rels_bad);
    assert_f5_nine_variant_shape("core", "0&x;", "\0&x;", 1, false, &coreprop_validate_raw_core);
    let aa_amp_plain = coreprop_validate_raw_core("\u{4141}\u{2626}".as_bytes().to_vec());
    for bom_count in 0..=2 {
        for (enc, bytes) in coreprop_encode_variants("\u{4141}\u{2626}", bom_count) {
            let rep = coreprop_validate_raw_core(bytes);
            assert_reports_grade_identically(&format!("F6 U+4141 U+2626 core ({enc}, bom={bom_count})"), &rep, &aa_amp_plain);
            assert_eq!(rep.checks_run, aa_amp_plain.checks_run);
        }
    }
}

#[test]
fn coreprop_r11_f1_profile_gate_prior_error_produces_fail() {
    // Delta round 9 Finding 1 (Major, profile gate): an early-return profile gate withholds
    // check_xml findings and COREPROP-TIMESTAMP and sets the incomplete flag, but Error/Corrupt
    // findings produced earlier (package::load or check_doctypes) take precedence in Acc::finish
    // and produce Verdict::Fail rather than Incomplete.
    let strict_rels = coreprop_strict_two_rels_xml();
    assert_eq!(strict_rels.len(), 375);

    // 1. Prepend an adverse internal-entity DOCTYPE to the Strict `_rels/.rels` body: across all
    //    9 variants on both plain `"a"` and leading-space clean cores, check_doctypes emits an
    //    XML-DOCTYPE Error before check_document's Strict gate returns early -> Fail, 6 checks,
    //    1 XML-DOCTYPE Error, 1 Strict-profile note, COREPROP-TIMESTAMP withheld.
    let doctype_strict_rels = format!("<!DOCTYPE Relationships [<!ENTITY x 'a'>]>{strict_rels}");
    let spaced_core = format!(" {}", coreprop_bare_body("2026-12-02T15:04:05Z"));
    for (label, payload) in [("plain 'a' core", "a"), ("leading-space core", spaced_core.as_str())] {
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(payload, bom_count) {
                let mut d = Doc::minimal();
                d.add_with_override("docProps/core.xml", CT_CORE_PROPS, bytes);
                d.set("_rels/.rels", doctype_strict_rels.as_bytes().to_vec());
                let rep = validate(&d);
                let tag = format!("R11-F1 doctype+strict {label} ({enc}, bom={bom_count})");
                assert_eq!(rep.verdict, Verdict::Fail, "{tag}: {rep:?}");
                assert_eq!(rep.checks_run.len(), 6, "{tag} checks: {:?}", rep.checks_run);
                assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}");
                assert_eq!(rep.findings.len(), 1, "{tag} findings: {:?}", rep.findings);
                let f = assert_finding(&rep, "XML-DOCTYPE", Some("_rels/.rels"));
                assert_eq!(f.severity, Severity::Error, "{tag}");
                assert_eq!(rep.coverage_notes.len(), 1, "{tag} notes: {:?}", rep.coverage_notes);
                assert!(rep.coverage_notes[0].contains("Strict OOXML profile is unsupported"), "{tag}");
            }
        }
    }

    // 2. Remove `word/document.xml` from the original Strict package: package::load emits
    //    PKG-NO-MAIN Error before check_document's Strict gate -> Fail, 6 checks, 1 PKG-NO-MAIN
    //    Error, 1 Strict-profile note, COREPROP-TIMESTAMP withheld.
    let mut d = Doc::minimal();
    d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("2026-12-02T15:04:05Z"));
    d.set("_rels/.rels", strict_rels.as_bytes().to_vec());
    d.remove("word/document.xml");
    let rep = validate(&d);
    assert_eq!(rep.verdict, Verdict::Fail, "R11-F1 missing-main strict: {rep:?}");
    assert_eq!(rep.checks_run.len(), 6, "R11-F1 missing-main strict checks: {:?}", rep.checks_run);
    assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(rep.findings.len(), 1, "R11-F1 missing-main strict findings: {:?}", rep.findings);
    let f = assert_finding(&rep, "PKG-NO-MAIN", None);
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(rep.coverage_notes.len(), 1, "R11-F1 missing-main strict notes: {:?}", rep.coverage_notes);
    assert!(rep.coverage_notes[0].contains("Strict OOXML profile is unsupported"));
}

#[test]
fn coreprop_r11_f2_entry_prefix_excludes_part_past_20000() {
    // Delta round 9 Finding 2 (Major, entry prefix): reaching check_xml does not mean check_xml
    // examined a part sitting past the 20,000-entry loader prefix (`Limits::default().entries`).
    let base_entries = {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("2026-12-02T15:04:05Z"));
        d.entries.retain(|(name, _)| name != "_rels/.rels");
        d.entries
    };
    assert_eq!(base_entries.len(), 4);

    let build_prefix_zip = |extra_prefix_rels: Option<(&str, &[u8])>, target_rels: &[u8], put_at_20000: bool| -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, data) in &base_entries {
            w.start_file(name.as_str(), opts).expect("start base file");
            w.write_all(data).expect("write base file");
        }
        let mut dir_count = 19_996usize;
        if let Some((name, data)) = extra_prefix_rels {
            w.start_file(name, opts).expect("start extra rels");
            w.write_all(data).expect("write extra rels");
            dir_count -= 1;
        }
        let before = if put_at_20000 { dir_count - 1 } else { dir_count };
        for i in 0..before {
            w.add_directory(format!("d/{i:05}/"), opts).expect("add dir");
        }
        w.start_file("_rels/.rels", opts).expect("start target rels");
        w.write_all(target_rels).expect("write target rels");
        if put_at_20000 {
            w.add_directory(format!("d/{before:05}/"), opts).expect("add trailing dir");
        }
        w.finish().expect("finish zip").into_inner()
    };

    let assert_unexamined_20001 = |tag: &str, zip_bytes: &[u8]| {
        assert!(zip_bytes.len() < (2 << 20), "{tag} expected < 2 MiB, got {}", zip_bytes.len());
        let rep = validate_bytes(zip_bytes);
        assert_eq!(rep.verdict, Verdict::Incomplete, "{tag}: {rep:?}");
        assert_eq!(rep.checks_run.len(), 49, "{tag} checks: {:?}", rep.checks_run);
        assert!(rep.checks_run.contains(&"XML-MALFORMED"), "{tag}");
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}");
        assert!(rep.findings.is_empty(), "{tag} findings: {:?}", rep.findings);
    };

    // 1. `_rels/.rels` at position 20,001: U+4141 across all 9 variants + 3-BOM controls, and
    //    `20 00 61 00` (LE0 space + `a`).
    for bom_count in 0..=3 {
        for (enc, bytes) in coreprop_encode_variants("\u{4141}", bom_count) {
            let zip_bytes = build_prefix_zip(None, &bytes, false);
            assert_unexamined_20001(&format!("R11-F2 pos20001 U+4141 ({enc}, bom={bom_count})"), &zip_bytes);
        }
    }
    let le0_space_a = [0x20u8, 0x00, 0x61, 0x00];
    assert_unexamined_20001("R11-F2 pos20001 LE0 space+a", &build_prefix_zip(None, &le0_space_a, false));

    // 2. Explicit Transitional profile via `_RELS/.RELS` in examined prefix + 19,995 dirs +
    //    `_rels/.rels` at position 20,001: both payloads still Incomplete / 49 checks / 0 findings.
    let valid_rels = coreprop_two_rels_xml();
    for (label, payload) in [("U+4141 raw", &[0x41u8, 0x41][..]), ("LE0 space+a", &le0_space_a[..])] {
        let zip_bytes = build_prefix_zip(Some(("_RELS/.RELS", valid_rels.as_bytes())), payload, false);
        assert_unexamined_20001(&format!("R11-F2 explicit-profile pos20001 {label}"), &zip_bytes);
    }

    // 3. Moving just `_rels/.rels` to position 20,000 yields Fail with XML-MALFORMED (and
    //    XML-INVALID-CHAR for the spaced LE0 case).
    let rep_4141 = validate_bytes(&build_prefix_zip(None, &[0x41u8, 0x41], true));
    assert_eq!(rep_4141.verdict, Verdict::Fail, "R11-F2 pos20000 41 41: {rep_4141:?}");
    assert_finding(&rep_4141, "XML-MALFORMED", Some("_rels/.rels"));
    assert!(!has(&rep_4141, "XML-INVALID-CHAR"));

    let rep_space = validate_bytes(&build_prefix_zip(None, &le0_space_a, true));
    assert_eq!(rep_space.verdict, Verdict::Fail, "R11-F2 pos20000 LE0 space+a: {rep_space:?}");
    assert_finding(&rep_space, "XML-MALFORMED", Some("_rels/.rels"));
    assert_finding(&rep_space, "XML-INVALID-CHAR", Some("_rels/.rels"));
}

#[test]
fn coreprop_r11_f3_zip_order_changes_examined_inventory() {
    // Delta round 9 Finding 3 (Major, ZIP order): ZIP-order independence holds only over a fixed
    // examined inventory with the same entry availability and delivered relationships; archive
    // order can move a case-variant `_rels/.rels` across the 20,000-entry prefix or the 512 MiB
    // aggregate byte limit and change profile, competing-root, or PKG-NO-MAIN decisions.

    // Part A: entry-prefix swap (position 20,001 vs 20,000).
    let base_entries = {
        let mut d = Doc::minimal();
        d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml_with_modified("2026-12-02T15:04:05Z"));
        d.set("_rels/.rels", coreprop_two_rels_xml().into_bytes());
        d.entries
    };
    assert_eq!(base_entries.len(), 5);

    let build_order_swap_zip = |second_rels: &[u8], inside_prefix: bool| -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, data) in &base_entries {
            w.start_file(name.as_str(), opts).expect("start base file");
            w.write_all(data).expect("write base file");
        }
        let dir_count = 19_995usize;
        let before = if inside_prefix { dir_count - 1 } else { dir_count };
        for i in 0..before {
            w.add_directory(format!("d/{i:05}/"), opts).expect("add dir");
        }
        w.start_file("_RELS/.RELS", opts).expect("start _RELS/.RELS");
        w.write_all(second_rels).expect("write _RELS/.RELS");
        if inside_prefix {
            w.add_directory(format!("d/{before:05}/"), opts).expect("add trailing dir");
        }
        w.finish().expect("finish zip").into_inner()
    };

    // A1: Strict `_RELS/.RELS` targeting `word/document.xml`.
    let strict_rels = coreprop_strict_two_rels_xml();
    let outside_strict = validate_bytes(&build_order_swap_zip(strict_rels.as_bytes(), false));
    assert_eq!((outside_strict.verdict, outside_strict.checks_run.len()), (Verdict::Incomplete, 49), "{outside_strict:?}");
    assert!(!outside_strict.coverage_notes.iter().any(|n| n.contains("mixed Transitional/Strict")));

    let inside_strict = validate_bytes(&build_order_swap_zip(strict_rels.as_bytes(), true));
    assert_eq!((inside_strict.verdict, inside_strict.checks_run.len()), (Verdict::Fail, 6), "{inside_strict:?}");
    assert_finding(&inside_strict, "PKG-CASE-COLLISION", None);
    assert!(inside_strict.coverage_notes.iter().any(|n| n.contains("mixed Transitional/Strict")));

    // A2: Second Transitional target `word/other.xml`.
    let competing_rels = rels_xml(
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/other.xml"/>"#,
    );
    let outside_competing = validate_bytes(&build_order_swap_zip(&competing_rels, false));
    assert_eq!((outside_competing.verdict, outside_competing.checks_run.len()), (Verdict::Incomplete, 49), "{outside_competing:?}");
    assert!(!outside_competing.coverage_notes.iter().any(|n| n.contains("ambiguous officeDocument")));

    let inside_competing = validate_bytes(&build_order_swap_zip(&competing_rels, true));
    assert_eq!((inside_competing.verdict, inside_competing.checks_run.len()), (Verdict::Fail, 25), "{inside_competing:?}");
    assert_finding(&inside_competing, "PKG-CASE-COLLISION", None);
    assert!(inside_competing.coverage_notes.iter().any(|n| n.contains("ambiguous officeDocument")));

    // Part B: aggregate byte-limit swap (512 MiB `total_bytes`).
    let empty_rels = rels_xml("");
    let mut agg_doc = Doc::minimal();
    agg_doc.set("[Content_Types].xml", crate::common::content_types_xml(&[("bin", "application/octet-stream")], &[]));
    agg_doc.set("_rels/.rels", empty_rels.clone());
    assert_eq!(agg_doc.entries.len(), 4);
    let combined_s: usize = agg_doc.entries.iter().map(|(_, b)| b.len()).sum();
    let part_256_mib: usize = 256 << 20;
    let b_bin_size = part_256_mib - combined_s;
    let zero_chunk = vec![0u8; 65_536];

    let write_zeros = |w: &mut zip::ZipWriter<Cursor<Vec<u8>>>, mut remaining: usize| {
        while remaining > 0 {
            let batch = remaining.min(zero_chunk.len());
            w.write_all(&zero_chunk[..batch]).expect("write zeros");
            remaining -= batch;
        }
    };
    let build_agg_zip = |second_rels_first: bool| -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in &agg_doc.entries {
            w.start_file(name.as_str(), opts).expect("start entry");
            w.write_all(data).expect("write entry");
        }
        w.start_file("a.bin", opts).expect("start a.bin");
        write_zeros(&mut w, part_256_mib);
        if second_rels_first {
            w.start_file("_RELS/.RELS", opts).expect("start _RELS/.RELS");
            w.write_all(&empty_rels).expect("write _RELS/.RELS");
            w.start_file("b.bin", opts).expect("start b.bin");
            write_zeros(&mut w, b_bin_size);
        } else {
            w.start_file("b.bin", opts).expect("start b.bin");
            write_zeros(&mut w, b_bin_size);
            w.start_file("_RELS/.RELS", opts).expect("start _RELS/.RELS");
            w.write_all(&empty_rels).expect("write _RELS/.RELS");
        }
        w.finish().expect("finish agg zip").into_inner()
    };

    let rels_skipped = validate_bytes(&build_agg_zip(false));
    assert_eq!((rels_skipped.verdict, rels_skipped.checks_run.len()), (Verdict::Fail, 56), "{rels_skipped:?}");
    assert_finding(&rels_skipped, "PKG-CASE-COLLISION", None);
    assert!(!has(&rels_skipped, "PKG-NO-MAIN"), "R11-F3 agg rels-skipped must not emit PKG-NO-MAIN");

    let bin_skipped = validate_bytes(&build_agg_zip(true));
    assert_eq!((bin_skipped.verdict, bin_skipped.checks_run.len()), (Verdict::Fail, 58), "{bin_skipped:?}");
    assert_finding(&bin_skipped, "PKG-CASE-COLLISION", None);
    assert!(assert_finding(&bin_skipped, "PKG-NO-MAIN", None).message.contains("no officeDocument relationship"), "{:?}", bin_skipped.findings);
}

#[test]
fn coreprop_r11_f4_finding_and_note_budgets_suppress_core_diagnostics() {
    // Delta round 9 Finding 4 (Minor, budgets): finding and note budgets (`findings_per_rule` =
    // 5,000, `notes` = 10,000) can suppress retention of a selected core part's diagnostic even
    // when detected within outer byte limits.

    // 1. 5,000 distinct unreferenced XML parts `<r>\0</r>` before a literal-NUL UTF-8 core:
    //    core retains only XML-MALFORMED; all 5,000 XML-INVALID-CHAR belong to earlier parts,
    //    and the cap notice is recorded.
    let mut d_find = Doc::minimal();
    d_find.set("_rels/.rels", coreprop_two_rels_xml().into_bytes());
    for i in 0..5_000usize {
        d_find.set(&format!("z/n{i:04}.xml"), b"<r>\0</r>".to_vec());
    }
    d_find.add_with_override("docProps/core.xml", CT_CORE_PROPS, b"\0".to_vec());
    let rep_find = validate(&d_find);
    assert_eq!((rep_find.verdict, rep_find.checks_run.len()), (Verdict::Fail, 58), "{rep_find:?}");
    assert!(!rep_find.checks_run.contains(&"COREPROP-TIMESTAMP"));
    let core_rules: Vec<_> = rep_find.findings.iter().filter(|f| f.part.as_deref() == Some("docProps/core.xml")).map(|f| f.rule).collect();
    assert_eq!(core_rules, vec!["XML-MALFORMED"], "core should retain only XML-MALFORMED");
    assert_eq!(rep_find.findings.iter().filter(|f| f.rule == "XML-INVALID-CHAR").count(), 5_000);
    assert!(rep_find.coverage_notes.iter().any(|n| n.contains("more than 5000 XML-INVALID-CHAR findings")));

    // 2. 10,000 distinct XML parts declaring `windows-1252` before lone U+00A0 in LE0 or BE0
    //    core: 10,000 notes ending with exhaustion marker, no core decode-loss note, while
    //    XML-MALFORMED on core remains.
    let unsup_part = br#"<?xml version="1.0" encoding="windows-1252"?><r/>"#;
    for (label, raw_core) in [("LE0 U+00A0", vec![0xA0u8, 0x00]), ("BE0 U+00A0", vec![0x00u8, 0xA0])] {
        let mut d_note = Doc::minimal();
        d_note.set("_rels/.rels", coreprop_two_rels_xml().into_bytes());
        for i in 0..10_000usize {
            d_note.set(&format!("z/u{i:05}.xml"), unsup_part.to_vec());
        }
        d_note.add_with_override("docProps/core.xml", CT_CORE_PROPS, raw_core);
        let rep_note = validate(&d_note);
        assert_eq!((rep_note.verdict, rep_note.checks_run.len()), (Verdict::Fail, 58), "{label}: {rep_note:?}");
        assert!(!rep_note.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}");
        assert_finding(&rep_note, "XML-MALFORMED", Some("docProps/core.xml"));
        assert_eq!(rep_note.coverage_notes.len(), 10_000, "{label} note count");
        assert_eq!(
            rep_note.coverage_notes.last().map(String::as_str),
            Some("coverage-note budget exhausted; additional explanations omitted"),
            "{label} exhaustion marker"
        );
        assert!(
            !rep_note.coverage_notes.iter().any(|n| n.contains("docProps/core.xml")),
            "{label} core decode-loss note should be suppressed by note budget"
        );
    }
}

#[test]
fn coreprop_r11_f5_two_view_raw_control_differs_in_media_magic() {
    // Delta round 9 Finding 5 (Major, two-view raw controls): overriding `docProps/core.xml` to
    // `image/bmp` and linking it via a main-document `image` relationship makes `check_media`
    // inspect the original wire bytes independently of XML decoding. Raw `42 4D` (`BM`, from
    // U+4D42 LE0 or U+424D BE0 — no `<`/`&` in either view, no BOM signature, no at-0 claim)
    // matches BMP magic, whereas +1/+2 UTF-8 BOMs + `42 4D` trigger MEDIA-MAGIC.
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let run_bmp_core = |raw_core: Vec<u8>| {
        let mut d = Doc::minimal();
        d.set("_rels/.rels", coreprop_two_rels_xml().into_bytes());
        d.add_with_override("docProps/core.xml", "image/bmp", raw_core);
        d.link_main("image", "/docProps/core.xml");
        validate(&d)
    };

    // Clean core still runs COREPROP-TIMESTAMP despite the `image/bmp` override.
    let clean = run_bmp_core(core_xml_with_modified("2026-12-02T15:04:05Z").into_bytes());
    assert!(clean.checks_run.contains(&"COREPROP-TIMESTAMP"), "clean bmp-overridden core: {clean:?}");

    let raw_bm_le0: Vec<u8> = "\u{4D42}".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let raw_bm_be0: Vec<u8> = "\u{424D}".encode_utf16().flat_map(u16::to_be_bytes).collect();
    assert_eq!(raw_bm_le0, b"BM");
    assert_eq!(raw_bm_be0, b"BM");

    let rep_raw = run_bmp_core(raw_bm_le0);
    assert_eq!(rep_raw.verdict, Verdict::Fail, "R11-F5 raw BM: {rep_raw:?}");
    assert_eq!(rep_raw.checks_run.len(), 56, "R11-F5 raw BM checks: {:?}", rep_raw.checks_run);
    assert!(!rep_raw.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(rep_raw.coverage_notes.len(), 1, "R11-F5 raw BM notes: {:?}", rep_raw.coverage_notes);
    assert_eq!(sorted_finding_rules(&rep_raw), vec!["XML-MALFORMED"]);

    for extra in 1..=2 {
        let ctrl = run_bmp_core([UTF8_BOM.repeat(extra), raw_bm_be0.clone()].concat());
        assert_eq!(ctrl.verdict, Verdict::Fail, "R11-F5 +{extra} BOM BM: {ctrl:?}");
        assert_eq!(ctrl.checks_run, rep_raw.checks_run, "R11-F5 +{extra} BOM checks");
        assert_eq!(ctrl.coverage_notes, rep_raw.coverage_notes, "R11-F5 +{extra} BOM notes");
        assert_eq!(sorted_finding_rules(&ctrl), vec!["MEDIA-MAGIC", "XML-MALFORMED"]);
    }
}

#[test]
fn coreprop_r11_f6_unclosed_declaration_bound_split() {
    // Delta round 9 Finding 6 (Minor, unclosed declaration): without a `?>` terminator,
    // `declared_encoding` returns `Declared::None` at EOF within `DECLARATION_SCAN_BOUND`
    // (1,048,576 counted bytes) -> Fail with XML-MALFORMED, and returns `Declared::Unterminated`
    // (`DecodeError::IncompleteDeclaration`) only when exceeding the bound -> Incomplete, 0
    // findings, 2 notes.
    const BOUND: usize = 1 << 20; // 1,048,576
    let eof_short = r#"<?xml version="1.0""#.to_string();
    let at_bound = format!("<?xml{}", " ".repeat(BOUND - 5));
    let over_bound = format!("<?xml{}", " ".repeat(BOUND - 4));
    assert_eq!(at_bound.len(), BOUND);
    assert_eq!(over_bound.len(), BOUND + 1);

    for (label, payload, expect_incomplete) in
        [("eof short", &eof_short, false), ("at 1,048,576 bound", &at_bound, false), ("at 1,048,577 over bound", &over_bound, true)]
    {
        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(payload, bom_count) {
                let rep = coreprop_validate_raw_core(bytes);
                let tag = format!("R11-F6 {label} ({enc}, bom={bom_count})");
                assert_eq!(rep.checks_run.len(), 58, "{tag} checks: {:?}", rep.checks_run);
                assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "{tag}");
                if expect_incomplete {
                    assert_eq!(rep.verdict, Verdict::Incomplete, "{tag}: {rep:?}");
                    assert!(rep.findings.is_empty(), "{tag} findings: {:?}", rep.findings);
                    assert_eq!(rep.coverage_notes.len(), 2, "{tag} notes: {:?}", rep.coverage_notes);
                } else {
                    assert_eq!(rep.verdict, Verdict::Fail, "{tag}: {rep:?}");
                    assert_eq!(sorted_finding_rules(&rep), vec!["XML-MALFORMED"], "{tag} findings: {:?}", rep.findings);
                }
            }
        }
    }
}

#[test]
fn coreprop_r11_f8_post_zero_markup_can_preserve_findings_and_joins() {
    // Delta round 9 Finding 8 (Minor, post-0 markup): post-0 markup losses are modal ("can"
    // occur, not categorical). `"x\0<foo"` has a post-0 truncated opener in both views and no
    // leading whitespace, BOM signature, or at-0 claim, yet produces one identical complete
    // report across all 9 variants on each part with no finding or join loss.
    let payload = "x\0<foo";
    let make_rels_bad = |raw: Vec<u8>| coreprop_validate_raw_rels(raw, "garbage");

    for (part_label, expected_checks, expected_notes, run) in [
        ("core", 58usize, 1usize, &coreprop_validate_raw_core as &dyn Fn(Vec<u8>) -> Report),
        ("rels", 56usize, 3usize, &make_rels_bad as &dyn Fn(Vec<u8>) -> Report),
    ] {
        let base = run(payload.as_bytes().to_vec());
        assert_eq!(base.verdict, Verdict::Fail, "R11-F8 {part_label} base: {base:?}");
        assert_eq!((base.checks_run.len(), base.coverage_notes.len()), (expected_checks, expected_notes), "R11-F8 {part_label} base");
        assert!(!base.checks_run.contains(&"COREPROP-TIMESTAMP"), "R11-F8 {part_label} base");
        assert_eq!(sorted_finding_rules(&base), vec!["XML-INVALID-CHAR", "XML-MALFORMED"], "R11-F8 {part_label} base");

        for bom_count in 0..=2 {
            for (enc, bytes) in coreprop_encode_variants(payload, bom_count) {
                let rep = run(bytes);
                let tag = format!("R11-F8 {part_label} ({enc}, bom={bom_count})");
                assert_eq!(rep, base, "{tag} must match complete report identically");
            }
        }
    }
}
