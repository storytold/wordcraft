//! Literal measured-cell table for `dcterms:W3CDTF` timestamps in core properties (#8425).
//!
//! Contract:
//! - Only cells explicitly measured against desktop Word (Windows Word, probe v2) produce
//!   `TimestampOutcome::Refuse(reason)` -> `COREPROP-TIMESTAMP` Error (`Observed`).
//! - Measured opening cells return `TimestampOutcome::Open` (no finding).
//! - Everything outside the measured table returns `TimestampOutcome::Unprobed` (abstains;
//!   no finding). There is no catch-all lexical fallback and no library RFC 3339 / chrono
//!   delegation deciding verdicts.
//! - Raw element text is graded verbatim without trimming or whitespace normalisation.
//! - `dcterms:modified` and `dcterms:created` use separate tables scoped strictly to each
//!   carrier's own measured rows.

use crate::scan::CoreTimestampKind;

/// Outcome of placing a raw `dcterms:W3CDTF` text value into the measured table.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimestampOutcome {
    /// Within a measured Word-opens cell (emits no finding).
    Open,
    /// Within a measured Word-refuses cell (emits `COREPROP-TIMESTAMP` Error / `Observed`).
    Refuse(RefuseReason),
    /// Outside every measured cell (abstains; emits no finding).
    Unprobed,
}

/// Machine-readable reason leaf for a measured refusal.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefuseReason {
    /// Empty text content (`""` or self-closing element).
    Empty,
    /// Measured whitespace mutation (space, TAB, or newline).
    Whitespace,
    /// Measured lexical-shape refusal (wrong separator, width, field count, or literal `"garbage"`).
    Lexical,
    /// Measured invalid calendar field or nonexistent calendar date.
    Calendar,
    /// Measured out-of-range clock field.
    TimeRange,
    /// Measured fractional-seconds syntax or length refusal.
    Fraction,
    /// Measured timezone or offset refusal.
    Timezone,
}

impl RefuseReason {
    /// Machine-readable leaf segment for `coreprops/dcterms-{created|modified}/{leaf}`.
    pub(crate) fn as_path_segment(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Whitespace => "whitespace",
            Self::Lexical => "lexical",
            Self::Calendar => "calendar",
            Self::TimeRange => "time-range",
            Self::Fraction => "fraction",
            Self::Timezone => "timezone",
        }
    }

    /// Short human-readable summary of the measured refusal ground.
    pub(crate) fn summary(self) -> &'static str {
        match self {
            Self::Empty => "measured empty timestamp refusal",
            Self::Whitespace => "measured raw whitespace refusal",
            Self::Lexical => "measured lexical-shape refusal",
            Self::Calendar => "measured calendar-date refusal",
            Self::TimeRange => "measured clock-range refusal",
            Self::Fraction => "measured fractional-seconds refusal",
            Self::Timezone => "measured timezone or offset refusal",
        }
    }
}

/// Classify a complete (non-truncated, non-unresolved) raw `dcterms:W3CDTF` element value
/// against the measured table for its carrier (`dcterms:modified` or `dcterms:created`).
pub(crate) fn classify_timestamp(kind: CoreTimestampKind, raw: &str) -> TimestampOutcome {
    match kind {
        CoreTimestampKind::Modified => classify_modified(raw),
        CoreTimestampKind::Created => classify_created(raw),
    }
}

/// Ordered disjoint matchers for the `dcterms:modified` measured table.
const MODIFIED_MATCHERS: &[fn(&str) -> Option<TimestampOutcome>] = &[
    match_modified_empty_or_whitespace,
    match_modified_canonical_datetime,
    match_modified_invalid_calendar_or_clock,
    match_modified_reduced_precision,
    match_modified_time_only,
    match_modified_lexical_refusals,
];

fn classify_modified(raw: &str) -> TimestampOutcome {
    for matcher in MODIFIED_MATCHERS {
        if let Some(outcome) = matcher(raw) {
            return outcome;
        }
    }
    TimestampOutcome::Unprobed
}

/// Enumerated literal tails on canonical `<valid-date>T<valid-time><tail>` for `dcterms:modified`.
const MODIFIED_TAIL_LITERALS: &[(&str, TimestampOutcome)] = &[
    ("", TimestampOutcome::Open),                                  // [T] no timezone
    ("Z", TimestampOutcome::Open),                                 // [T] canonical UTC
    ("+0200", TimestampOutcome::Open),                             // [T] compact +0200
    ("z", TimestampOutcome::Refuse(RefuseReason::Timezone)),       // [T] lowercase z
    ("UTC", TimestampOutcome::Refuse(RefuseReason::Timezone)),     // [T] UTC suffix
    ("GMT", TimestampOutcome::Refuse(RefuseReason::Timezone)),     // [T] GMT suffix
    ("ZZ", TimestampOutcome::Refuse(RefuseReason::Timezone)),      // [T] double Z
    ("+02", TimestampOutcome::Refuse(RefuseReason::Timezone)),     // [T] hour-only offset
    ("+2:00", TimestampOutcome::Refuse(RefuseReason::Timezone)),   // [T] 1-digit-hour offset
    ("+2500", TimestampOutcome::Refuse(RefuseReason::Timezone)),   // [B/A] compact hour-25
    ("+02:100", TimestampOutcome::Refuse(RefuseReason::Timezone)), // [B/A] 3-digit minute width
    ("+99:99", TimestampOutcome::Refuse(RefuseReason::Timezone)),  // [B/A] extreme offset
    (".Z", TimestampOutcome::Refuse(RefuseReason::Fraction)),      // [T] trailing dot
];

/// Enumerated refusal tails on valid year-month (`YYYY-MM<tail>`).
const YEAR_MONTH_REFUSE_TAILS: &[&str] = &[
    "Z",      // [A/B] 2026-12Z
    "+02:00", // [A/B] 2026-12+02:00
    "-05:00", // [B27] 2026-12-05:00
];

/// Enumerated refusal tails on valid date-only (`YYYY-MM-DD<tail>`).
const DATE_ONLY_REFUSE_TAILS: &[&str] = &[
    "Z",      // [T] 2026-12-02Z
    "z",      // [A/B] 2026-12-02z
    "+02:00", // [T] 2026-12-02+02:00
    "+0200",  // [B25] 2026-12-02+0200
];

/// Minimum and maximum measured in-range colon offset totals in minutes (`-12:00..=+13:00`).
const OFFSET_OPEN_MIN_MINUTES: i32 = -720;
const OFFSET_OPEN_MAX_MINUTES: i32 = 780;
/// Probed out-of-range colon offset bounds in total minutes (`-25:00..=-12:01` and `+13:01..=+25:99`).
const OFFSET_REFUSE_NEG_MIN_MINUTES: i32 = -1500;
const OFFSET_REFUSE_POS_MAX_MINUTES: i32 = 1599;

// ---------------------------------------------------------------------------
// dcterms:modified matchers
// ---------------------------------------------------------------------------

fn match_modified_empty_or_whitespace(raw: &str) -> Option<TimestampOutcome> {
    if raw.is_empty() {
        return Some(TimestampOutcome::Refuse(RefuseReason::Empty));
    }
    if raw.as_bytes().iter().all(|&b| b == b' ') {
        return Some(TimestampOutcome::Refuse(RefuseReason::Whitespace));
    }
    if is_measured_whitespace_utc(raw) {
        return Some(TimestampOutcome::Refuse(RefuseReason::Whitespace));
    }
    None
}

/// Measured raw whitespace shapes around or inside canonical UTC datetime `[T, A, B31-33]`.
fn is_measured_whitespace_utc(raw: &str) -> bool {
    if raw.strip_prefix(' ').is_some_and(is_canonical_utc) || raw.strip_suffix(' ').is_some_and(is_canonical_utc) {
        return true;
    }
    if raw.strip_prefix('\t').is_some_and(is_canonical_utc) || raw.strip_suffix('\t').is_some_and(is_canonical_utc) {
        return true;
    }
    if is_tab_separator_utc(raw) {
        return true;
    }
    if raw.strip_prefix('\n').is_some_and(is_canonical_utc) {
        return true;
    }
    raw.strip_prefix('\n').and_then(|s| s.strip_suffix('\n')).is_some_and(|s| is_canonical_utc(s.trim_start_matches(' ')))
}

fn is_tab_separator_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20 && b[10] == b'\t' && b[19] == b'Z' && is_valid_date(&raw[..10]) && is_valid_time(&raw[11..19])
}

fn match_modified_canonical_datetime(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() < 19 || b[10] != b'T' || !is_valid_date(&raw[..10]) || !is_valid_time(&raw[11..19]) {
        return None;
    }
    let tail = &raw[19..];
    for &(lit, outcome) in MODIFIED_TAIL_LITERALS {
        if tail == lit {
            return Some(outcome);
        }
    }
    if let Some(outcome) = classify_colon_offset_tail(tail) {
        return Some(outcome);
    }
    if tail.starts_with(',') {
        return classify_comma_fraction_tail(tail);
    }
    if tail.starts_with('.') {
        return classify_dot_fraction_tail(tail);
    }
    None
}

fn classify_colon_offset_tail(tail: &str) -> Option<TimestampOutcome> {
    let (_, total) = decode_colon_offset(tail)?;
    if (OFFSET_OPEN_MIN_MINUTES..=OFFSET_OPEN_MAX_MINUTES).contains(&total) {
        Some(TimestampOutcome::Open)
    } else if (OFFSET_OPEN_MAX_MINUTES + 1..=OFFSET_REFUSE_POS_MAX_MINUTES).contains(&total)
        || (OFFSET_REFUSE_NEG_MIN_MINUTES..=OFFSET_OPEN_MIN_MINUTES - 1).contains(&total)
    {
        Some(TimestampOutcome::Refuse(RefuseReason::Timezone))
    } else {
        None
    }
}

fn classify_comma_fraction_tail(tail: &str) -> Option<TimestampOutcome> {
    let digits = tail.strip_prefix(',')?.strip_suffix('Z')?;
    (!digits.is_empty() && is_ascii_digits(digits)).then_some(TimestampOutcome::Refuse(RefuseReason::Fraction))
}

fn classify_dot_fraction_tail(tail: &str) -> Option<TimestampOutcome> {
    let after_dot = tail.strip_prefix('.')?;
    let digits = after_dot.as_bytes().iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let tz = &after_dot[digits..];
    if tz.is_empty() || tz == "Z" {
        return match digits {
            1..=8 => Some(TimestampOutcome::Open),
            9..=10 => Some(TimestampOutcome::Refuse(RefuseReason::Fraction)),
            _ => None,
        };
    }
    if digits == 7 && (tz == "z" || tz == "+25:00") {
        return Some(TimestampOutcome::Refuse(RefuseReason::Timezone));
    }
    let (sign, total) = decode_colon_offset(tz)?;
    if !(OFFSET_OPEN_MIN_MINUTES..=OFFSET_OPEN_MAX_MINUTES).contains(&total) {
        return None;
    }
    classify_offset_fraction_digits(sign, digits)
}

fn classify_offset_fraction_digits(sign: i32, digits: usize) -> Option<TimestampOutcome> {
    if (1..=3).contains(&digits) {
        Some(TimestampOutcome::Open)
    } else if (sign > 0 && (4..=8).contains(&digits)) || (sign < 0 && (4..=6).contains(&digits)) {
        Some(TimestampOutcome::Refuse(RefuseReason::Fraction))
    } else {
        None
    }
}

fn match_modified_invalid_calendar_or_clock(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' {
        return None;
    }
    let (y, m, d) = (read_digits_u16(&raw[0..4])?, read_two_digits(&raw[5..7])?, read_two_digits(&raw[8..10])?);
    let (hh, mm, ss) = (read_two_digits(&raw[11..13])?, read_two_digits(&raw[14..16])?, read_two_digits(&raw[17..19])?);
    let valid_date = is_valid_ymd(y, m, d);
    let valid_time = is_valid_hms(hh, mm, ss);
    if valid_time && !valid_date && is_measured_bad_calendar_ymd(y, m, d) {
        return Some(TimestampOutcome::Refuse(RefuseReason::Calendar));
    }
    if valid_date && !valid_time && is_measured_bad_clock_hms(hh, mm, ss) {
        return Some(TimestampOutcome::Refuse(RefuseReason::TimeRange));
    }
    None
}

/// Enumerated invalid calendar dates on canonical `YYYY-MM-DDTHH:MM:SSZ` `[T, B]`.
fn is_measured_bad_calendar_ymd(y: u16, m: u8, d: u8) -> bool {
    if y == 0 && (1..=12).contains(&m) && (1..=days_in_month(2026, m)).contains(&d) {
        return true;
    }
    if (1..=9999).contains(&y) && (m == 0 || m == 13) && (1..=31).contains(&d) {
        return true;
    }
    if (1..=9999).contains(&y) && (1..=12).contains(&m) && (d == 0 || d == 32) {
        return true;
    }
    if (y == 1900 || y == 2025) && m == 2 && d == 29 {
        return true;
    }
    (1..=9999).contains(&y) && ((m == 2 && d == 30) || (m == 4 && d == 31))
}

/// Enumerated invalid clock triples on canonical `YYYY-MM-DDTHH:MM:SSZ` `[T, B]`.
fn is_measured_bad_clock_hms(hh: u8, mm: u8, ss: u8) -> bool {
    (hh, mm, ss) == (24, 0, 0)
        || ((hh == 25 || hh == 26) && mm <= 59 && ss <= 59)
        || (hh <= 23 && mm == 60 && ss <= 59)
        || (hh <= 23 && mm <= 59 && (ss == 60 || ss == 61))
}

fn match_modified_reduced_precision(raw: &str) -> Option<TimestampOutcome> {
    if let Some(outcome) = match_year_only(raw) {
        return Some(outcome);
    }
    if let Some(outcome) = match_year_month(raw) {
        return Some(outcome);
    }
    match_date_only(raw)
}

fn match_year_only(raw: &str) -> Option<TimestampOutcome> {
    if raw.len() == 4 && is_valid_year(raw) {
        return Some(TimestampOutcome::Open);
    }
    if raw.len() == 5 && raw.ends_with('Z') && is_valid_year(&raw[..4]) {
        return Some(TimestampOutcome::Refuse(RefuseReason::Timezone));
    }
    None
}

fn match_year_month(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() < 7 || b[4] != b'-' {
        return None;
    }
    let y = read_digits_u16(&raw[0..4])?;
    let m = read_two_digits(&raw[5..7])?;
    if raw.len() == 7 {
        if (1..=9999).contains(&y) && (1..=12).contains(&m) {
            return Some(TimestampOutcome::Open);
        }
        if (y == 0 && (1..=12).contains(&m)) || ((1..=9999).contains(&y) && (m == 0 || m == 13)) {
            return Some(TimestampOutcome::Refuse(RefuseReason::Calendar));
        }
        return None;
    }
    if (1..=9999).contains(&y) && (1..=12).contains(&m) && matches_literal_table(YEAR_MONTH_REFUSE_TAILS, &raw[7..]) {
        return Some(TimestampOutcome::Refuse(RefuseReason::Timezone));
    }
    None
}

fn match_date_only(raw: &str) -> Option<TimestampOutcome> {
    if raw == "2025-02-29" {
        return Some(TimestampOutcome::Refuse(RefuseReason::Calendar));
    }
    if raw.len() == 10 && is_valid_date(raw) {
        return Some(TimestampOutcome::Open);
    }
    if raw.len() > 10 && is_valid_date(&raw[..10]) && matches_literal_table(DATE_ONLY_REFUSE_TAILS, &raw[10..]) {
        return Some(TimestampOutcome::Refuse(RefuseReason::Timezone));
    }
    None
}

fn matches_literal_table(table: &[&str], value: &str) -> bool {
    for &lit in table {
        if lit == value {
            return true;
        }
    }
    false
}

/// Separate time-only carrier table (`15:04:05Z`, `15:04:05.123456789Z`, `25:04:05+02:00`, `15:04:05z`).
fn match_modified_time_only(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() == 9 && is_valid_time(&raw[..8]) {
        return match b[8] {
            b'Z' => Some(TimestampOutcome::Open),
            b'z' => Some(TimestampOutcome::Refuse(RefuseReason::Timezone)),
            _ => None,
        };
    }
    if b.len() == 19 && b[8] == b'.' && b[18] == b'Z' && is_valid_time(&raw[..8]) && is_ascii_digits(&raw[9..18]) {
        return Some(TimestampOutcome::Open);
    }
    if b.len() == 14 && raw.starts_with("25:") && b[5] == b':' && &raw[8..] == "+02:00" && is_valid_mm_ss(&raw[3..8]) {
        return Some(TimestampOutcome::Refuse(RefuseReason::TimeRange));
    }
    None
}

/// Enumerated lexical-format refusal matchers for `dcterms:modified` `[T, B]`.
const LEXICAL_REFUSAL_MATCHERS: &[fn(&str) -> bool] = &[
    is_literal_garbage,
    is_missing_seconds_utc,
    is_space_or_lower_t_utc,
    is_basic_or_no_colons_utc,
    is_slash_or_dot_date_utc,
    is_us_week_ordinal_or_epoch,
    is_wrong_year_width_utc,
    is_single_digit_field_utc,
];

fn match_modified_lexical_refusals(raw: &str) -> Option<TimestampOutcome> {
    LEXICAL_REFUSAL_MATCHERS.iter().any(|m| m(raw)).then_some(TimestampOutcome::Refuse(RefuseReason::Lexical))
}

fn is_literal_garbage(raw: &str) -> bool {
    raw == "garbage"
}

fn is_missing_seconds_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 17
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b'Z'
        && is_valid_date(&raw[..10])
        && read_two_digits(&raw[11..13]).is_some_and(|hh| hh <= 23)
        && read_two_digits(&raw[14..16]).is_some_and(|mm| mm <= 59)
}

fn is_space_or_lower_t_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20 && matches!(b[10], b' ' | b't') && b[19] == b'Z' && is_valid_date(&raw[..10]) && is_valid_time(&raw[11..19])
}

fn is_basic_or_no_colons_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() == 16 && b[8] == b'T' && b[15] == b'Z' {
        return is_valid_compact_date(&raw[0..8]) && is_valid_compact_time(&raw[9..15]);
    }
    b.len() == 18 && b[10] == b'T' && b[17] == b'Z' && is_valid_date(&raw[..10]) && is_valid_compact_time(&raw[11..17])
}

fn is_slash_or_dot_date_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 20 || b[10] != b'T' || b[19] != b'Z' || !is_valid_time(&raw[11..19]) {
        return false;
    }
    let sep = b[4];
    matches!(sep, b'/' | b'.')
        && b[7] == sep
        && read_digits_u16(&raw[0..4])
            .zip(read_two_digits(&raw[5..7]))
            .zip(read_two_digits(&raw[8..10]))
            .is_some_and(|((y, m), d)| is_valid_ymd(y, m, d))
}

fn is_us_week_ordinal_or_epoch(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() == 10 && is_ascii_digits(raw) {
        return true;
    }
    if b.len() == 10 && b[2] == b'/' && b[5] == b'/' {
        return read_two_digits(&raw[0..2])
            .zip(read_two_digits(&raw[3..5]))
            .zip(read_digits_u16(&raw[6..10]))
            .is_some_and(|((m, d), y)| is_valid_ymd(y, m, d));
    }
    if b.len() == 10 && b[4] == b'-' && b[5] == b'W' && b[8] == b'-' {
        return is_valid_year(&raw[0..4]) && read_two_digits(&raw[6..8]).is_some_and(|w| (1..=53).contains(&w)) && matches!(b[9], b'1'..=b'7');
    }
    b.len() == 8 && b[4] == b'-' && is_valid_year(&raw[0..4]) && read_digits_u16(&raw[5..8]).is_some_and(|d| (1..=366).contains(&d))
}

fn is_wrong_year_width_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    let Some((year_len, rest)) = (match b.len() {
        18 => Some((2usize, &raw[2..])),
        21 => Some((5usize, &raw[5..])),
        _ => None,
    }) else {
        return false;
    };
    let rb = rest.as_bytes();
    is_ascii_digits(&raw[..year_len])
        && rb[0] == b'-'
        && rb[3] == b'-'
        && rb[6] == b'T'
        && rb[15] == b'Z'
        && read_two_digits(&rest[1..3]).zip(read_two_digits(&rest[4..6])).is_some_and(|(m, d)| is_valid_ymd(2026, m, d))
        && is_valid_time(&rest[7..15])
}

fn is_single_digit_field_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 19 || b[18] != b'Z' {
        return false;
    }
    is_single_digit_month_or_day_utc(raw) || is_single_digit_hour_or_minute_utc(raw)
}

fn is_single_digit_month_or_day_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b[4] != b'-' || b[9] != b'T' || !is_valid_time(&raw[10..18]) {
        return false;
    }
    let Some(y) = read_digits_u16(&raw[0..4]).filter(|y| *y >= 1) else {
        return false;
    };
    // YYYY-M-DDTHH:MM:SSZ
    if b[6] == b'-' && matches!(b[5], b'1'..=b'9') {
        return read_two_digits(&raw[7..9]).is_some_and(|d| is_valid_ymd(y, b[5] - b'0', d));
    }
    // YYYY-MM-DTHH:MM:SSZ
    if b[7] == b'-' && matches!(b[8], b'1'..=b'9') {
        return read_two_digits(&raw[5..7]).is_some_and(|m| is_valid_ymd(y, m, b[8] - b'0'));
    }
    false
}

fn is_single_digit_hour_or_minute_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b[10] != b'T' || !is_valid_date(&raw[..10]) {
        return false;
    }
    // YYYY-MM-DDTH:MM:SSZ
    if b[12] == b':' && b[15] == b':' && b[11].is_ascii_digit() {
        return is_valid_mm_ss(&raw[13..18]);
    }
    // YYYY-MM-DDTHH:M:SSZ
    b[13] == b':'
        && b[15] == b':'
        && b[14].is_ascii_digit()
        && read_two_digits(&raw[11..13]).is_some_and(|hh| hh <= 23)
        && read_two_digits(&raw[16..18]).is_some_and(|ss| ss <= 59)
}

// ---------------------------------------------------------------------------
// dcterms:created matcher (§3.3 measured rows ONLY; everything else abstains)
// ---------------------------------------------------------------------------

/// Enumerated literal tails on canonical `<valid-date>T<valid-time><tail>` for `dcterms:created` `[A §6]`.
const CREATED_TAIL_LITERALS: &[(&str, TimestampOutcome)] = &[
    ("Z", TimestampOutcome::Open),
    ("+02:00", TimestampOutcome::Open),
    ("+0200", TimestampOutcome::Open),
    ("", TimestampOutcome::Open),
    ("z", TimestampOutcome::Refuse(RefuseReason::Timezone)),
    ("UTC", TimestampOutcome::Refuse(RefuseReason::Timezone)),
];

fn classify_created(raw: &str) -> TimestampOutcome {
    if raw.is_empty() {
        return TimestampOutcome::Refuse(RefuseReason::Empty);
    }
    if raw == "garbage" {
        return TimestampOutcome::Refuse(RefuseReason::Lexical);
    }
    if let Some(outcome) = match_created_canonical_datetime(raw) {
        return outcome;
    }
    if is_valid_date(raw) {
        return TimestampOutcome::Open;
    }
    if is_created_bad_hour_25(raw) {
        return TimestampOutcome::Refuse(RefuseReason::TimeRange);
    }
    if is_created_bad_month_13(raw) {
        return TimestampOutcome::Refuse(RefuseReason::Calendar);
    }
    if is_missing_seconds_utc(raw) || is_created_space_sep_utc(raw) {
        return TimestampOutcome::Refuse(RefuseReason::Lexical);
    }
    TimestampOutcome::Unprobed
}

fn match_created_canonical_datetime(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() < 19 || b[10] != b'T' || !is_valid_date(&raw[..10]) || !is_valid_time(&raw[11..19]) {
        return None;
    }
    let tail = &raw[19..];
    for &(lit, outcome) in CREATED_TAIL_LITERALS {
        if tail == lit {
            return Some(outcome);
        }
    }
    let frac = tail.strip_prefix('.')?.strip_suffix('Z')?;
    if !is_ascii_digits(frac) {
        return None;
    }
    match frac.len() {
        3 => Some(TimestampOutcome::Open),                           // [A §6] fractional seconds (.123Z)
        9 => Some(TimestampOutcome::Refuse(RefuseReason::Fraction)), // [B36] 9-digit fraction
        _ => None,
    }
}

fn is_created_bad_hour_25(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20
        && b[10] == b'T'
        && raw[11..14] == *"25:"
        && b[16] == b':'
        && b[19] == b'Z'
        && is_valid_date(&raw[..10])
        && is_valid_mm_ss(&raw[14..19])
}

fn is_created_bad_month_13(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20
        && &raw[4..8] == "-13-"
        && b[10] == b'T'
        && b[19] == b'Z'
        && is_valid_year(&raw[0..4])
        && read_two_digits(&raw[8..10]).is_some_and(|d| (1..=31).contains(&d))
        && is_valid_time(&raw[11..19])
}

fn is_created_space_sep_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20 && b[10] == b' ' && b[19] == b'Z' && is_valid_date(&raw[..10]) && is_valid_time(&raw[11..19])
}

// ---------------------------------------------------------------------------
// Pure ASCII carrier-slot helpers (no chrono, no panics)
// ---------------------------------------------------------------------------

fn is_canonical_utc(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 20 && b[10] == b'T' && b[19] == b'Z' && is_valid_date(&s[..10]) && is_valid_time(&s[11..19])
}

fn is_valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && read_digits_u16(&s[0..4]).zip(read_two_digits(&s[5..7])).zip(read_two_digits(&s[8..10])).is_some_and(|((y, m), d)| is_valid_ymd(y, m, d))
}

fn is_valid_compact_date(s: &str) -> bool {
    s.len() == 8
        && read_digits_u16(&s[0..4]).zip(read_two_digits(&s[4..6])).zip(read_two_digits(&s[6..8])).is_some_and(|((y, m), d)| is_valid_ymd(y, m, d))
}

fn is_valid_time(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 8
        && b[2] == b':'
        && b[5] == b':'
        && read_two_digits(&s[0..2])
            .zip(read_two_digits(&s[3..5]))
            .zip(read_two_digits(&s[6..8]))
            .is_some_and(|((hh, mm), ss)| is_valid_hms(hh, mm, ss))
}

fn is_valid_compact_time(s: &str) -> bool {
    s.len() == 6
        && read_two_digits(&s[0..2])
            .zip(read_two_digits(&s[2..4]))
            .zip(read_two_digits(&s[4..6]))
            .is_some_and(|((hh, mm), ss)| is_valid_hms(hh, mm, ss))
}

fn is_valid_mm_ss(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5 && b[2] == b':' && read_two_digits(&s[0..2]).is_some_and(|mm| mm <= 59) && read_two_digits(&s[3..5]).is_some_and(|ss| ss <= 59)
}

fn is_valid_year(s: &str) -> bool {
    read_digits_u16(s).is_some_and(|y| (1..=9999).contains(&y))
}

fn is_valid_ymd(y: u16, m: u8, d: u8) -> bool {
    (1..=9999).contains(&y) && (1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d)
}

fn is_valid_hms(hh: u8, mm: u8, ss: u8) -> bool {
    hh <= 23 && mm <= 59 && ss <= 59
}

fn days_in_month(y: u16, m: u8) -> u8 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

/// Decode an exact 6-byte colon offset `±HH:MM` (2 ASCII digits each) into `(sign, total_minutes)`.
fn decode_colon_offset(s: &str) -> Option<(i32, i32)> {
    let b = s.as_bytes();
    if b.len() != 6 || b[3] != b':' {
        return None;
    }
    let sign = match b[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hh = i32::from(read_two_digits(&s[1..3])?);
    let mm = i32::from(read_two_digits(&s[4..6])?);
    Some((sign, sign * (hh * 60 + mm)))
}

fn is_ascii_digits(s: &str) -> bool {
    s.as_bytes().iter().all(u8::is_ascii_digit)
}

fn read_two_digits(s: &str) -> Option<u8> {
    if s.len() != 2 || !is_ascii_digits(s) {
        return None;
    }
    s.parse().ok()
}

fn read_digits_u16(s: &str) -> Option<u16> {
    if s.is_empty() || !is_ascii_digits(s) {
        return None;
    }
    s.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_total_minute_boundaries_match_measured_range() {
        for open in [
            "2026-12-02T15:04:05+00:00",
            "2026-12-02T15:04:05-00:00",
            "2026-12-02T15:04:05+02:60",
            "2026-12-02T15:04:05+02:99",
            "2026-12-02T15:04:05+13:00",
            "2026-12-02T15:04:05-12:00",
        ] {
            assert!(classify_timestamp(CoreTimestampKind::Modified, open) == TimestampOutcome::Open, "{open}");
        }
        for refuse in [
            "2026-12-02T15:04:05+13:01",
            "2026-12-02T15:04:05+26:00",
            "2026-12-02T15:04:05+25:99",
            "2026-12-02T15:04:05+99:99",
            "2026-12-02T15:04:05-12:01",
            "2026-12-02T15:04:05-25:00",
        ] {
            assert!(classify_timestamp(CoreTimestampKind::Modified, refuse) == TimestampOutcome::Refuse(RefuseReason::Timezone), "{refuse}");
        }
        for unprobed in [
            "2026-12-02T15:04:05+27:00",
            "2026-12-02T15:04:05-26:00",
            "2026-12-02T15:04:05+0500",
            "2026-12-02T15:04:05-0500",
            "2026-12-02T15:04:05+",
            "2026-12-02T15:04:05+5:00",
            "2026-12-02T15:04:05-2:00",
            "2026-12-02T15:04:05+02:",
            "2026-12-02T15:04:05\u{2212}05:00",
        ] {
            assert!(classify_timestamp(CoreTimestampKind::Modified, unprobed) == TimestampOutcome::Unprobed, "{unprobed}");
        }
    }

    #[test]
    fn fraction_cliffs_split_by_suffix_and_abstain_outside_measured_cells() {
        for n in 1..=8 {
            let z = format!("2026-12-02T15:04:05.{}Z", "1".repeat(n));
            let bare = format!("2026-12-02T15:04:05.{}", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &z) == TimestampOutcome::Open, "{z}");
            assert!(classify_timestamp(CoreTimestampKind::Modified, &bare) == TimestampOutcome::Open, "{bare}");
        }
        for n in 9..=10 {
            let z = format!("2026-12-02T15:04:05.{}Z", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &z) == TimestampOutcome::Refuse(RefuseReason::Fraction), "{z}");
        }
        assert!(classify_timestamp(CoreTimestampKind::Modified, "2026-12-02T15:04:05.12345678901Z") == TimestampOutcome::Unprobed);

        for n in 1..=3 {
            let pos = format!("2026-12-02T15:04:05.{}+02:00", "1".repeat(n));
            let neg = format!("2026-12-02T15:04:05.{}-05:00", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &pos) == TimestampOutcome::Open, "{pos}");
            assert!(classify_timestamp(CoreTimestampKind::Modified, &neg) == TimestampOutcome::Open, "{neg}");
        }
        for n in 4..=8 {
            let pos = format!("2026-12-02T15:04:05.{}+02:00", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &pos) == TimestampOutcome::Refuse(RefuseReason::Fraction), "{pos}");
        }
        for n in 4..=6 {
            let neg = format!("2026-12-02T15:04:05.{}-05:00", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &neg) == TimestampOutcome::Refuse(RefuseReason::Fraction), "{neg}");
        }
        for unprobed in [
            "2026-12-02T15:04:05.1234567890+02:00",
            "2026-12-02T15:04:05.1234567890-05:00",
            "2026-12-02T15:04:05.123z",
            "2026-12-02T15:04:05.12345678z",
            "2026-12-02T15:04:05.",
            "2026-12-02T15:04:05.abcZ",
        ] {
            assert!(classify_timestamp(CoreTimestampKind::Modified, unprobed) == TimestampOutcome::Unprobed, "{unprobed}");
        }
    }

    #[test]
    fn created_carrier_only_grades_its_own_measured_rows() {
        assert!(classify_timestamp(CoreTimestampKind::Created, "2026-12-02T15:04:05.123456789Z") == TimestampOutcome::Refuse(RefuseReason::Fraction));
        for unprobed_on_created in [
            "2026-12-02T24:00:00Z",
            "2026-12-02T15:04:60Z",
            "2026-12-02T15:04:05+25:00",
            "2026-12-02T15:04:05+14:00",
            "2026-12-02T15:04:05GMT",
            "2026-12-02T15:04:05,123Z",
            " 2026-12-02T15:04:05Z",
            "2026-12-02Z",
            "2025-02-29",
            "2026-12-02T15:04:05.1234567890Z",
            "2026-12-02T15:04:05.1234+02:00",
        ] {
            assert!(
                classify_timestamp(CoreTimestampKind::Created, unprobed_on_created) == TimestampOutcome::Unprobed,
                "created must abstain on {unprobed_on_created:?}"
            );
        }
    }
}
