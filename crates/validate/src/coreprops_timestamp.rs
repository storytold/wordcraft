//! Family-level measured predicate classifier for `dcterms:W3CDTF` timestamps in core properties (#8425).
//!
//! Contract (Family-Level Measured Predicate Contract — see `crates/validate/corpus/EVIDENCE.md`):
//! - Every `TimestampOutcome::Refuse(reason)` -> `COREPROP-TIMESTAMP` Error (`Observed`) is backed
//!   by a family-level predicate measured against desktop Word (Windows Word, probe v2) on its own
//!   syntactic branch, with bracketed cliffs + persistence samples, mechanism separation (on bare
//!   datetimes, unseparated carry-over slices `+12:61..=+12:99` / `-11:61..=-11:99` abstain), and
//!   validated-slot invariance.
//! - Measured opening cells return `TimestampOutcome::Open` (no finding).
//! - Everything outside the measured predicates returns `TimestampOutcome::Unprobed` (abstains;
//!   no finding). There is no catch-all lexical fallback and no library RFC 3339 / chrono string
//!   parsing deciding verdicts (`chrono::NaiveDate` constructors are used only for calendar-date
//!   validity predicates on already byte-matched numeric fields).
//! - Classification sees XML-normalized character data — the capture path has already applied
//!   XML 1.0 line-end normalization (physical CRLF/CR become LF; character references such as
//!   `&#13;` stay distinct) — and the classifier applies no application-level trimming or further
//!   normalization.
//! - `dcterms:modified` and `dcterms:created` use separate tables scoped strictly to each
//!   carrier's own measured branches and refusal shapes.

use chrono::{NaiveDate, Weekday};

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
    /// Measured nested child element inside `dcterms:modified` (`[G83-85]`).
    NestedChild,
    /// Measured over-length text value inside `dcterms:modified` (`[G82]` 300 digits, `[G86]` canonical UTC + 260 trailing digits).
    Overlong,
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
            Self::NestedChild => "nested-child",
            Self::Overlong => "overlong",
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
            Self::NestedChild => "measured nested-child refusal",
            Self::Overlong => "measured over-length value refusal",
        }
    }
}

/// Classify a complete (non-truncated, non-unresolved) raw `dcterms:W3CDTF` element value
/// against the measured table for its carrier (`dcterms:modified` or `dcterms:created`).
pub(crate) fn classify_timestamp(kind: CoreTimestampKind, raw: &str) -> TimestampOutcome {
    if !raw.is_ascii() {
        return TimestampOutcome::Unprobed;
    }
    match kind {
        CoreTimestampKind::Modified => classify_modified(raw),
        CoreTimestampKind::Created => classify_created(raw),
    }
}

/// Whether a capture-truncated `dcterms:modified` value matches one of the two measured
/// over-length refusal shapes using only bounded streaming facts:
/// - `[G82]`: 300 ASCII digits (`[0-9]{300}`).
/// - `[G86]`: canonical UTC prefix (`YYYY-MM-DDTHH:MM:SSZ`) followed by 260 trailing ASCII digits (280 bytes total).
///
/// Any other truncated value falls outside the measured envelope and must abstain with `Incomplete` coverage.
pub(crate) fn is_measured_overlong_modified(prefix: &str, byte_len: usize, overflow_all_ascii_digits: bool) -> bool {
    if !overflow_all_ascii_digits {
        return false;
    }
    if byte_len == 300 && is_ascii_digits(prefix.as_bytes()) {
        return true;
    }
    byte_len == 280 && prefix.get(..20).is_some_and(is_canonical_utc) && prefix.as_bytes().get(20..).is_some_and(is_ascii_digits)
}

/// Ordered disjoint matchers for the `dcterms:modified` measured table.
const MODIFIED_MATCHERS: &[fn(&str) -> Option<TimestampOutcome>] = &[
    match_empty_or_whitespace,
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

fn match_empty_or_whitespace(raw: &str) -> Option<TimestampOutcome> {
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
    if is_tab_after_t_utc(raw) {
        return true;
    }
    if raw.strip_prefix('\n').is_some_and(is_canonical_utc) {
        return true;
    }
    raw.strip_prefix('\n').and_then(|s| s.strip_suffix('\n')).is_some_and(|s| is_canonical_utc(s.trim_start_matches(' ')))
}

/// `[B31]` (`F31-tab-between.docx`): embedded TAB immediately after `T` (`YYYY-MM-DDT\tHH:MM:SSZ`, 21 bytes).
fn is_tab_after_t_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 21 && b[10] == b'T' && b[11] == b'\t' && b[20] == b'Z' && is_valid_date(&b[..10]) && is_valid_time(&b[12..20])
}

fn match_modified_canonical_datetime(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() < 19 || b[10] != b'T' || !is_valid_date(&b[..10]) || !is_valid_time(&b[11..19]) {
        return None;
    }
    let tail = raw.get(19..)?;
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

fn is_measured_refuse_colon_offset(sign: i32, hh: u8, mm: u8, total: i32) -> bool {
    match sign {
        1 => ((hh == 13 && mm >= 1) || hh >= 14) && total <= OFFSET_REFUSE_POS_MAX_MINUTES,
        -1 => ((hh == 12 && mm >= 1) || hh >= 13) && total >= OFFSET_REFUSE_NEG_MIN_MINUTES,
        _ => false,
    }
}

fn classify_colon_offset_tail(tail: &str) -> Option<TimestampOutcome> {
    let (sign, hh, mm, total) = decode_colon_offset(tail.as_bytes())?;
    if (OFFSET_OPEN_MIN_MINUTES..=OFFSET_OPEN_MAX_MINUTES).contains(&total) {
        Some(TimestampOutcome::Open)
    } else if is_measured_refuse_colon_offset(sign, hh, mm, total) {
        Some(TimestampOutcome::Refuse(RefuseReason::Timezone))
    } else {
        None
    }
}

fn classify_comma_fraction_tail(tail: &str) -> Option<TimestampOutcome> {
    let digits = tail.strip_prefix(',')?.strip_suffix('Z')?;
    (!digits.is_empty() && is_ascii_digits(digits.as_bytes())).then_some(TimestampOutcome::Refuse(RefuseReason::Fraction))
}

fn classify_dot_fraction_tail(tail: &str) -> Option<TimestampOutcome> {
    let after_dot = tail.strip_prefix('.')?;
    let digits = after_dot.as_bytes().iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let tz = after_dot.get(digits..)?;
    if tz == "Z" {
        return Some(if digits <= 8 { TimestampOutcome::Open } else { TimestampOutcome::Refuse(RefuseReason::Fraction) });
    }
    if tz.is_empty() {
        return if (6..=9).contains(&digits) {
            Some(TimestampOutcome::Open)
        } else if digits >= 10 {
            Some(TimestampOutcome::Refuse(RefuseReason::Fraction))
        } else {
            None
        };
    }
    if tz == "z" {
        return Some(TimestampOutcome::Refuse(RefuseReason::Timezone));
    }
    let (_, _, _, total) = decode_colon_offset(tz.as_bytes())?;
    if (OFFSET_OPEN_MIN_MINUTES..=OFFSET_OPEN_MAX_MINUTES).contains(&total) {
        return Some(if digits <= 3 { TimestampOutcome::Open } else { TimestampOutcome::Refuse(RefuseReason::Fraction) });
    }
    Some(TimestampOutcome::Refuse(RefuseReason::Timezone))
}

fn match_modified_invalid_calendar_or_clock(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' {
        return None;
    }
    let (y, m, d) = (read_digits_u16(&b[0..4])?, read_two_digits(&b[5..7])?, read_two_digits(&b[8..10])?);
    let (hh, mm, ss) = (read_two_digits(&b[11..13])?, read_two_digits(&b[14..16])?, read_two_digits(&b[17..19])?);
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

/// Enumerated invalid calendar dates on canonical `YYYY-MM-DDTHH:MM:SSZ` `[T, B, G01-14]`.
fn is_measured_bad_calendar_ymd(y: u16, m: u8, d: u8) -> bool {
    if y == 0 && is_valid_ymd(2026, m, d) {
        return true;
    }
    if (1..=9999).contains(&y) && (m == 0 || m == 13) && (1..=31).contains(&d) {
        return true;
    }
    if (1..=9999).contains(&y) && (1..=12).contains(&m) && (d == 0 || d == 32) {
        return true;
    }
    is_measured_bad_month_day(y, m, d)
}

/// Nonexistent month-day combinations measured on both datetime and date-only (`[T, B, B3, G01-03, G12-18]`).
fn is_measured_bad_month_day(y: u16, m: u8, d: u8) -> bool {
    (1..=9999).contains(&y) && ((m == 2 && d == 29 && !is_valid_ymd(y, 2, 29)) || (m == 2 && d == 30) || (m == 4 && d == 31))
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
    let b = raw.as_bytes();
    if b.len() == 4 && is_valid_year(b) {
        return Some(TimestampOutcome::Open);
    }
    if b.len() == 5 && b[4] == b'Z' && is_valid_year(&b[..4]) {
        return Some(TimestampOutcome::Refuse(RefuseReason::Timezone));
    }
    None
}

fn match_year_month(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() < 7 || b[4] != b'-' {
        return None;
    }
    let y = read_digits_u16(&b[0..4])?;
    let m = read_two_digits(&b[5..7])?;
    if b.len() == 7 {
        if (1..=9999).contains(&y) && (1..=12).contains(&m) {
            return Some(TimestampOutcome::Open);
        }
        if (y == 0 && (1..=12).contains(&m)) || ((1..=9999).contains(&y) && (m == 0 || m == 13)) {
            return Some(TimestampOutcome::Refuse(RefuseReason::Calendar));
        }
        return None;
    }
    if (1..=9999).contains(&y) && (1..=12).contains(&m) && raw.get(7..).is_some_and(|tail| matches_literal_table(YEAR_MONTH_REFUSE_TAILS, tail)) {
        return Some(TimestampOutcome::Refuse(RefuseReason::Timezone));
    }
    None
}

fn match_date_only(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() == 10 && b[4] == b'-' && b[7] == b'-' {
        let (y, m, d) = (read_digits_u16(&b[0..4])?, read_two_digits(&b[5..7])?, read_two_digits(&b[8..10])?);
        if is_valid_ymd(y, m, d) {
            return Some(TimestampOutcome::Open);
        }
        if is_measured_bad_month_day(y, m, d) {
            return Some(TimestampOutcome::Refuse(RefuseReason::Calendar));
        }
        return None;
    }
    if b.len() > 10 && is_valid_date(&b[..10]) && raw.get(10..).is_some_and(|tail| matches_literal_table(DATE_ONLY_REFUSE_TAILS, tail)) {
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

/// Separate time-only carrier table (`[T]`, `[B28-30]`, `[G30-32]`, `[G87-89]`).
fn match_modified_time_only(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() == 14 && b.starts_with(b"25:") && b[5] == b':' && &b[8..] == b"+02:00" && is_valid_mm_ss(&b[3..8]) {
        return Some(TimestampOutcome::Refuse(RefuseReason::TimeRange));
    }
    if b.len() > 8 && is_valid_time(&b[..8]) {
        return classify_time_only_tail(raw.get(8..)?);
    }
    None
}

fn classify_time_only_tail(tail: &str) -> Option<TimestampOutcome> {
    match tail {
        "Z" | "+02:00" => Some(TimestampOutcome::Open),
        "z" => Some(TimestampOutcome::Refuse(RefuseReason::Timezone)),
        _ if tail.starts_with(',') => classify_comma_fraction_tail(tail),
        _ if tail.starts_with('.') => classify_time_only_dot_fraction(tail),
        _ => None,
    }
}

fn classify_time_only_dot_fraction(tail: &str) -> Option<TimestampOutcome> {
    let digits = tail.strip_prefix('.')?.strip_suffix('Z')?;
    (matches!(digits.len(), 3 | 9) && is_ascii_digits(digits.as_bytes())).then_some(TimestampOutcome::Open)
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
        && is_valid_date(&b[..10])
        && read_two_digits(&b[11..13]).is_some_and(|hh| hh <= 23)
        && read_two_digits(&b[14..16]).is_some_and(|mm| mm <= 59)
}

fn is_space_or_lower_t_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20 && matches!(b[10], b' ' | b't') && b[19] == b'Z' && is_valid_date(&b[..10]) && is_valid_time(&b[11..19])
}

fn is_basic_or_no_colons_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() == 16 && b[8] == b'T' && b[15] == b'Z' {
        return is_valid_compact_date(&b[0..8]) && is_valid_compact_time(&b[9..15]);
    }
    b.len() == 18 && b[10] == b'T' && b[17] == b'Z' && is_valid_date(&b[..10]) && is_valid_compact_time(&b[11..17])
}

fn is_slash_or_dot_date_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 20 || b[10] != b'T' || b[19] != b'Z' || !is_valid_time(&b[11..19]) {
        return false;
    }
    let sep = b[4];
    matches!(sep, b'/' | b'.')
        && b[7] == sep
        && read_digits_u16(&b[0..4]).zip(read_two_digits(&b[5..7])).zip(read_two_digits(&b[8..10])).is_some_and(|((y, m), d)| is_valid_ymd(y, m, d))
}

fn is_us_week_ordinal_or_epoch(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() == 10 && is_ascii_digits(b) {
        return true;
    }
    if b.len() == 10 && b[2] == b'/' && b[5] == b'/' {
        return read_two_digits(&b[0..2])
            .zip(read_two_digits(&b[3..5]))
            .zip(read_digits_u16(&b[6..10]))
            .is_some_and(|((m, d), y)| is_valid_ymd(y, m, d));
    }
    if b.len() == 10 && b[4] == b'-' && b[5] == b'W' && b[8] == b'-' {
        return read_digits_u16(&b[0..4]).zip(read_two_digits(&b[6..8])).is_some_and(|(y, w)| is_valid_iso_week_date(y, w, b[9]));
    }
    b.len() == 8 && b[4] == b'-' && read_digits_u16(&b[0..4]).zip(read_digits_u16(&b[5..8])).is_some_and(|(y, d)| is_valid_ordinal_date(y, d))
}

fn is_wrong_year_width_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    let Some((year_len, rb)) = (match b.len() {
        18 => Some((2usize, &b[2..])),
        21 => Some((5usize, &b[5..])),
        _ => None,
    }) else {
        return false;
    };
    is_ascii_digits(&b[..year_len])
        && rb[0] == b'-'
        && rb[3] == b'-'
        && rb[6] == b'T'
        && rb[15] == b'Z'
        && read_two_digits(&rb[1..3]).zip(read_two_digits(&rb[4..6])).is_some_and(|(m, d)| is_valid_ymd(2026, m, d))
        && is_valid_time(&rb[7..15])
}

fn is_single_digit_field_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 19 || b[18] != b'Z' {
        return false;
    }
    is_single_digit_month_or_day_utc(b) || is_single_digit_hour_or_minute_utc(b)
}

fn is_single_digit_month_or_day_utc(b: &[u8]) -> bool {
    if b[4] != b'-' || b[9] != b'T' || !is_valid_time(&b[10..18]) {
        return false;
    }
    let Some(y) = read_digits_u16(&b[0..4]).filter(|y| *y >= 1) else {
        return false;
    };
    // YYYY-M-DDTHH:MM:SSZ
    if b[6] == b'-' && matches!(b[5], b'1'..=b'9') {
        return read_two_digits(&b[7..9]).is_some_and(|d| is_valid_ymd(y, b[5] - b'0', d));
    }
    // YYYY-MM-DTHH:MM:SSZ
    if b[7] == b'-' && matches!(b[8], b'1'..=b'9') {
        return read_two_digits(&b[5..7]).is_some_and(|m| is_valid_ymd(y, m, b[8] - b'0'));
    }
    false
}

fn is_single_digit_hour_or_minute_utc(b: &[u8]) -> bool {
    if b[10] != b'T' || !is_valid_date(&b[..10]) {
        return false;
    }
    // YYYY-MM-DDTH:MM:SSZ
    if b[12] == b':' && b[15] == b':' && b[11].is_ascii_digit() {
        return is_valid_mm_ss(&b[13..18]);
    }
    // YYYY-MM-DDTHH:M:SSZ
    b[13] == b':'
        && b[15] == b':'
        && b[14].is_ascii_digit()
        && read_two_digits(&b[11..13]).is_some_and(|hh| hh <= 23)
        && read_two_digits(&b[16..18]).is_some_and(|ss| ss <= 59)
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
    if let Some(outcome) = match_created_empty_or_whitespace(raw) {
        return outcome;
    }
    if raw == "garbage" {
        return TimestampOutcome::Refuse(RefuseReason::Lexical);
    }
    if let Some(outcome) = match_created_canonical_datetime(raw) {
        return outcome;
    }
    if is_valid_date(raw.as_bytes()) {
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

/// Measured empty and raw whitespace shapes on `dcterms:created` (`[A §6]`, `[G81]`, `[H22-26]`).
fn match_created_empty_or_whitespace(raw: &str) -> Option<TimestampOutcome> {
    if raw.is_empty() {
        return Some(TimestampOutcome::Refuse(RefuseReason::Empty));
    }
    if raw.strip_prefix(' ').is_some_and(is_canonical_utc)
        || raw.strip_suffix(' ').is_some_and(is_canonical_utc)
        || raw.strip_prefix('\t').is_some_and(is_canonical_utc)
        || raw.strip_prefix('\n').is_some_and(is_canonical_utc)
        || raw.strip_suffix('\n').is_some_and(is_canonical_utc)
    {
        return Some(TimestampOutcome::Refuse(RefuseReason::Whitespace));
    }
    None
}

fn match_created_canonical_datetime(raw: &str) -> Option<TimestampOutcome> {
    let b = raw.as_bytes();
    if b.len() < 19 || b[10] != b'T' || !is_valid_date(&b[..10]) || !is_valid_time(&b[11..19]) {
        return None;
    }
    let tail = raw.get(19..)?;
    for &(lit, outcome) in CREATED_TAIL_LITERALS {
        if tail == lit {
            return Some(outcome);
        }
    }
    let frac = tail.strip_prefix('.')?.strip_suffix('Z')?;
    if !is_ascii_digits(frac.as_bytes()) {
        return None;
    }
    match frac.len() {
        3 | 5..=8 => Some(TimestampOutcome::Open), // [A §6] 3-digit, [G80] 5-digit, [H27-29] 6-8 digits
        9 => Some(TimestampOutcome::Refuse(RefuseReason::Fraction)), // [B36] 9-digit fraction
        _ => None,
    }
}

fn is_created_bad_hour_25(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20 && b[10] == b'T' && &b[11..14] == b"25:" && b[16] == b':' && b[19] == b'Z' && is_valid_date(&b[..10]) && is_valid_mm_ss(&b[14..19])
}

fn is_created_bad_month_13(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20
        && &b[4..8] == b"-13-"
        && b[10] == b'T'
        && b[19] == b'Z'
        && is_valid_year(&b[0..4])
        && read_two_digits(&b[8..10]).is_some_and(|d| (1..=31).contains(&d))
        && is_valid_time(&b[11..19])
}

fn is_created_space_sep_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 20 && b[10] == b' ' && b[19] == b'Z' && is_valid_date(&b[..10]) && is_valid_time(&b[11..19])
}

// ---------------------------------------------------------------------------
// Pure ASCII carrier-slot helpers (byte-indexed; calendar predicates via chrono::NaiveDate, no panics)
// ---------------------------------------------------------------------------

fn is_canonical_utc(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 20 && b[10] == b'T' && b[19] == b'Z' && is_valid_date(&b[..10]) && is_valid_time(&b[11..19])
}

fn is_valid_date(b: &[u8]) -> bool {
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && read_digits_u16(&b[0..4]).zip(read_two_digits(&b[5..7])).zip(read_two_digits(&b[8..10])).is_some_and(|((y, m), d)| is_valid_ymd(y, m, d))
}

fn is_valid_compact_date(b: &[u8]) -> bool {
    b.len() == 8
        && read_digits_u16(&b[0..4]).zip(read_two_digits(&b[4..6])).zip(read_two_digits(&b[6..8])).is_some_and(|((y, m), d)| is_valid_ymd(y, m, d))
}

fn is_valid_time(b: &[u8]) -> bool {
    b.len() == 8
        && b[2] == b':'
        && b[5] == b':'
        && read_two_digits(&b[0..2])
            .zip(read_two_digits(&b[3..5]))
            .zip(read_two_digits(&b[6..8]))
            .is_some_and(|((hh, mm), ss)| is_valid_hms(hh, mm, ss))
}

fn is_valid_compact_time(b: &[u8]) -> bool {
    b.len() == 6
        && read_two_digits(&b[0..2])
            .zip(read_two_digits(&b[2..4]))
            .zip(read_two_digits(&b[4..6]))
            .is_some_and(|((hh, mm), ss)| is_valid_hms(hh, mm, ss))
}

fn is_valid_mm_ss(b: &[u8]) -> bool {
    b.len() == 5 && b[2] == b':' && read_two_digits(&b[0..2]).is_some_and(|mm| mm <= 59) && read_two_digits(&b[3..5]).is_some_and(|ss| ss <= 59)
}

fn is_valid_year(b: &[u8]) -> bool {
    read_digits_u16(b).is_some_and(|y| (1..=9999).contains(&y))
}

fn is_valid_ymd(y: u16, m: u8, d: u8) -> bool {
    (1..=9999).contains(&y) && NaiveDate::from_ymd_opt(i32::from(y), u32::from(m), u32::from(d)).is_some()
}

fn is_valid_ordinal_date(y: u16, ordinal: u16) -> bool {
    (1..=9999).contains(&y) && NaiveDate::from_yo_opt(i32::from(y), u32::from(ordinal)).is_some()
}

fn is_valid_iso_week_date(y: u16, week: u8, day_byte: u8) -> bool {
    let weekday = match day_byte {
        b'1' => Weekday::Mon,
        b'2' => Weekday::Tue,
        b'3' => Weekday::Wed,
        b'4' => Weekday::Thu,
        b'5' => Weekday::Fri,
        b'6' => Weekday::Sat,
        b'7' => Weekday::Sun,
        _ => return false,
    };
    (1..=9999).contains(&y) && NaiveDate::from_isoywd_opt(i32::from(y), u32::from(week), weekday).is_some()
}

fn is_valid_hms(hh: u8, mm: u8, ss: u8) -> bool {
    hh <= 23 && mm <= 59 && ss <= 59
}

/// Decode an exact 6-byte colon offset `±HH:MM` (2 ASCII digits each) into `(sign, hh, mm, total_minutes)`.
fn decode_colon_offset(b: &[u8]) -> Option<(i32, u8, u8, i32)> {
    if b.len() != 6 || b[3] != b':' {
        return None;
    }
    let sign = match b[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hh = read_two_digits(&b[1..3])?;
    let mm = read_two_digits(&b[4..6])?;
    Some((sign, hh, mm, sign * (i32::from(hh) * 60 + i32::from(mm))))
}

fn is_ascii_digits(b: &[u8]) -> bool {
    b.iter().all(u8::is_ascii_digit)
}

fn read_two_digits(b: &[u8]) -> Option<u8> {
    if b.len() != 2 || !is_ascii_digits(b) {
        return None;
    }
    Some((b[0] - b'0') * 10 + (b[1] - b'0'))
}

fn read_digits_u16(b: &[u8]) -> Option<u16> {
    if b.is_empty() || !is_ascii_digits(b) {
        return None;
    }
    let mut acc: u16 = 0;
    for &byte in b {
        acc = acc.checked_mul(10)?.checked_add(u16::from(byte - b'0'))?;
    }
    Some(acc)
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
            "2026-12-02T15:04:05+12:61",
            "2026-12-02T15:04:05-11:61",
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
            assert!(classify_timestamp(CoreTimestampKind::Modified, &z) == TimestampOutcome::Open, "{z}");
        }
        for n in [9, 10, 11, 12, 13, 16] {
            let z = format!("2026-12-02T15:04:05.{}Z", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &z) == TimestampOutcome::Refuse(RefuseReason::Fraction), "{z}");
        }
        for n in 1..=5 {
            let bare = format!("2026-12-02T15:04:05.{}", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &bare) == TimestampOutcome::Unprobed, "{bare}");
        }
        for n in 6..=9 {
            let bare = format!("2026-12-02T15:04:05.{}", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &bare) == TimestampOutcome::Open, "{bare}");
        }
        for n in [10, 16] {
            let bare = format!("2026-12-02T15:04:05.{}", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &bare) == TimestampOutcome::Refuse(RefuseReason::Fraction), "{bare}");
        }

        for n in 1..=3 {
            let pos = format!("2026-12-02T15:04:05.{}+02:00", "1".repeat(n));
            let neg = format!("2026-12-02T15:04:05.{}-05:00", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &pos) == TimestampOutcome::Open, "{pos}");
            assert!(classify_timestamp(CoreTimestampKind::Modified, &neg) == TimestampOutcome::Open, "{neg}");
        }
        for n in [4, 5, 6, 7, 8, 9, 10, 11, 16] {
            let pos = format!("2026-12-02T15:04:05.{}+02:00", "1".repeat(n));
            let neg = format!("2026-12-02T15:04:05.{}-05:00", "1".repeat(n));
            assert!(classify_timestamp(CoreTimestampKind::Modified, &pos) == TimestampOutcome::Refuse(RefuseReason::Fraction), "{pos}");
            assert!(classify_timestamp(CoreTimestampKind::Modified, &neg) == TimestampOutcome::Refuse(RefuseReason::Fraction), "{neg}");
        }
        // RESULTS4/RESULTS5 clean-carrier control (+05:00) and RESULTS6 1-digit window-edge opens (-720, +780).
        for open_edge in ["2026-12-02T15:04:05.1+05:00", "2026-12-02T15:04:05.1-12:00", "2026-12-02T15:04:05.1+13:00", "2026-12-02T15:04:05.1+12:60"]
        {
            assert!(classify_timestamp(CoreTimestampKind::Modified, open_edge) == TimestampOutcome::Open, "{open_edge}");
        }
        for refuse_tz in [
            "2026-12-02T15:04:05.1z",
            "2026-12-02T15:04:05.12z",
            "2026-12-02T15:04:05.123z",
            "2026-12-02T15:04:05.1234567z",
            "2026-12-02T15:04:05.12345678z",
            "2026-12-02T15:04:05.123456789z",
            "2026-12-02T15:04:05.1234567890123456z",
            // RESULTS6 (+781, -721, -779, -780) & RESULTS5 discrete inner samples (+781, +840, +841, +900; -780, -781, -840, -841, -900)
            "2026-12-02T15:04:05.1+12:61",
            "2026-12-02T15:04:05.12+12:61",
            "2026-12-02T15:04:05.1+13:01",
            "2026-12-02T15:04:05.1+13:60",
            "2026-12-02T15:04:05.1+13:61",
            "2026-12-02T15:04:05.1+14:00",
            "2026-12-02T15:04:05.1234+14:00",
            "2026-12-02T15:04:05.1+14:01",
            "2026-12-02T15:04:05.1234+14:01",
            "2026-12-02T15:04:05.1+15:00",
            "2026-12-02T15:04:05.1-12:01",
            "2026-12-02T15:04:05.1-11:61",
            "2026-12-02T15:04:05.1-12:59",
            "2026-12-02T15:04:05.1-12:60",
            "2026-12-02T15:04:05.1-12:61",
            "2026-12-02T15:04:05.1-13:00",
            "2026-12-02T15:04:05.1-13:61",
            "2026-12-02T15:04:05.1-14:00",
            "2026-12-02T15:04:05.1234-14:00",
            "2026-12-02T15:04:05.1-14:01",
            "2026-12-02T15:04:05.1234-14:01",
            "2026-12-02T15:04:05.1-15:00",
            // Outer-region checks: .1+24:59 (+1499) is directly measured in RESULTS4 (F06); .1-24:59 (-1499)
            // is interpolation; .1+24:60 and .1-24:60 are unsampled spellings of the measured totals ±1500;
            // .1234+25:00 (G44) and .1234567+25:00 ([A/B]) come from earlier evidence ([A/B, G44]);
            // .1234-25:00 is a 4-digit length extrapolation at -25:00 (-1500); the other entries are RESULTS4
            // discrete outer samples (+25:00 at fraction lengths 1, 2, 3, 5, 8, plus 1-digit samples at
            // +1501, +1561, +1599, +1600, +6039, -1500, -1501, -1599, -6039; ±99:99 = ±6039).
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
            "2026-12-02T15:04:05.1234-25:00",
            "2026-12-02T15:04:05.1-25:01",
            "2026-12-02T15:04:05.1-26:39",
            "2026-12-02T15:04:05.1-99:99",
        ] {
            assert!(classify_timestamp(CoreTimestampKind::Modified, refuse_tz) == TimestampOutcome::Refuse(RefuseReason::Timezone), "{refuse_tz}");
        }
        for time_only_comma in ["15:04:05,1Z", "15:04:05,12Z", "15:04:05,123Z", "15:04:05,123456789Z"] {
            assert!(
                classify_timestamp(CoreTimestampKind::Modified, time_only_comma) == TimestampOutcome::Refuse(RefuseReason::Fraction),
                "{time_only_comma}"
            );
        }
        for unprobed in ["2026-12-02T15:04:05.", "2026-12-02T15:04:05.abcZ"] {
            assert!(classify_timestamp(CoreTimestampKind::Modified, unprobed) == TimestampOutcome::Unprobed, "{unprobed}");
        }
    }

    #[test]
    fn created_carrier_only_grades_its_own_measured_rows() {
        for open in [
            "2026-12-02T15:04:05.123Z",
            "2026-12-02T15:04:05.12345Z",
            "2026-12-02T15:04:05.123456Z",
            "2026-12-02T15:04:05.1234567Z",
            "2026-12-02T15:04:05.12345678Z",
        ] {
            assert!(classify_timestamp(CoreTimestampKind::Created, open) == TimestampOutcome::Open, "{open:?}");
        }
        assert!(classify_timestamp(CoreTimestampKind::Created, "2026-12-02T15:04:05.123456789Z") == TimestampOutcome::Refuse(RefuseReason::Fraction));
        for ws in [" 2026-12-02T15:04:05Z", "2026-12-02T15:04:05Z ", "\t2026-12-02T15:04:05Z", "\n2026-12-02T15:04:05Z", "2026-12-02T15:04:05Z\n"] {
            assert!(classify_timestamp(CoreTimestampKind::Created, ws) == TimestampOutcome::Refuse(RefuseReason::Whitespace), "{ws:?}");
        }
        for unprobed_on_created in [
            "2026-12-02T24:00:00Z",
            "2026-12-02T15:04:60Z",
            "2026-12-02T15:04:05+25:00",
            "2026-12-02T15:04:05+14:00",
            "2026-12-02T15:04:05GMT",
            "2026-12-02T15:04:05,123Z",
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
        ] {
            assert!(
                classify_timestamp(CoreTimestampKind::Created, unprobed_on_created) == TimestampOutcome::Unprobed,
                "created must abstain on {unprobed_on_created:?}"
            );
        }
    }

    #[test]
    fn leap_year_date_only_and_time_only_results2_cells_match() {
        for cal_refuse in
            ["2026-02-29T15:04:05Z", "2023-02-29T23:59:59Z", "2100-02-29T15:04:05Z", "1900-02-29", "2026-02-29", "2026-02-30", "2026-04-31"]
        {
            assert!(classify_timestamp(CoreTimestampKind::Modified, cal_refuse) == TimestampOutcome::Refuse(RefuseReason::Calendar), "{cal_refuse}");
        }
        assert!(classify_timestamp(CoreTimestampKind::Modified, "2000-02-29") == TimestampOutcome::Open);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "2024-02-29") == TimestampOutcome::Open);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "15:04:05+02:00") == TimestampOutcome::Open);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "15:04:05.123Z") == TimestampOutcome::Open);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "15:04:05,123Z") == TimestampOutcome::Refuse(RefuseReason::Fraction));
    }

    #[test]
    fn f5_time_only_offsets_other_than_probed_plus0200_return_unprobed() {
        assert!(classify_timestamp(CoreTimestampKind::Modified, "15:04:05+02:00") == TimestampOutcome::Open);
        for unprobed in ["15:04:05+12:60", "15:04:05-12:00", "15:04:05+02:99", "15:04:05+00:00", "15:04:05-05:00", "15:04:05+13:00"] {
            assert!(classify_timestamp(CoreTimestampKind::Modified, unprobed) == TimestampOutcome::Unprobed, "{unprobed}");
        }
    }

    #[test]
    fn non_ascii_inputs_abstain_without_panicking() {
        let non_ascii = [
            "2026-12-0\u{00E9}Z",                                         // byte 10 inside 2-byte char (old :347)
            "202\u{00E9}-13-02T15:04:05Z",                                // bytes 4..8 cross char boundary (old :594)
            "2026-12-02T15:04:0\u{00E9}Z",                                // byte 19 inside 2-byte char
            "2026-12-02T25:\u{00E9}4:05Z",                                // byte 14 inside 2-byte char
            "2026-\u{00E9}2",                                             // byte 7 inside 2-byte char
            "15:04:0\u{00E9}",                                            // byte 8 inside 2-byte char
            "25:04:\u{00E9}+02:00",                                       // byte 8 inside 2-byte char
            "a\u{00E9}-12-02T15:04:05Z",                                  // len 18, byte 2 inside 2-byte char
            "2026\u{00E9}-12-02T15:04:05Z",                               // len 21, byte 5 inside 2-byte char
            "\u{00E9}\u{00E9}\u{00E9}\u{00E9}T\u{00E9}\u{00E9}\u{00E9}Z", // compact date/time non-ASCII
            "\u{2603}\u{2603}\u{2603}\u{2603}\u{2603}\u{2603}ab",         // 20-byte multibyte
            "2026-12-02T15:04:05\u{2212}05:00",
            "\u{00A0}2026-12-02T15:04:05Z",
        ];
        for s in non_ascii {
            assert!(classify_timestamp(CoreTimestampKind::Modified, s) == TimestampOutcome::Unprobed, "modified {s:?}");
            assert!(classify_timestamp(CoreTimestampKind::Created, s) == TimestampOutcome::Unprobed, "created {s:?}");
            // Direct helper calls must also be char-boundary-safe without the outer ASCII guard.
            assert!(match_date_only(s).is_none(), "match_date_only {s:?}");
            assert!(!is_created_bad_month_13(s), "is_created_bad_month_13 {s:?}");
            assert!(!is_created_bad_hour_25(s), "is_created_bad_hour_25 {s:?}");
            assert!(match_modified_time_only(s).is_none(), "match_modified_time_only {s:?}");
            assert!(!is_wrong_year_width_utc(s), "is_wrong_year_width_utc {s:?}");
            assert!(!is_basic_or_no_colons_utc(s), "is_basic_or_no_colons_utc {s:?}");
        }
    }

    #[test]
    fn chrono_calendar_predicates_match_year_bounds_and_iso_week_rules() {
        // Year 0000 is valid in proleptic Gregorian chrono::NaiveDate but must remain outside 1..=9999.
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0000-01-01T00:00:00Z") == TimestampOutcome::Refuse(RefuseReason::Calendar));
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0000-02-29T00:00:00Z") == TimestampOutcome::Unprobed);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0000-01-01") == TimestampOutcome::Unprobed);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0000-001") == TimestampOutcome::Unprobed);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0000-W01-1") == TimestampOutcome::Unprobed);

        // Endpoint years 0001 and 9999 stay valid for YMD, ordinal, and ISO week predicates.
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0001-01-01T00:00:00Z") == TimestampOutcome::Open);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "9999-12-31T23:59:59Z") == TimestampOutcome::Open);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0001-365") == TimestampOutcome::Refuse(RefuseReason::Lexical));
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0001-366") == TimestampOutcome::Unprobed);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0001-W52-7") == TimestampOutcome::Refuse(RefuseReason::Lexical));
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0001-W53-1") == TimestampOutcome::Unprobed);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "0004-W53-7") == TimestampOutcome::Refuse(RefuseReason::Lexical));
        assert!(classify_timestamp(CoreTimestampKind::Modified, "9999-W52-7") == TimestampOutcome::Refuse(RefuseReason::Lexical));
        assert!(classify_timestamp(CoreTimestampKind::Modified, "9999-W53-1") == TimestampOutcome::Unprobed);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "2026-W53-0") == TimestampOutcome::Unprobed);
        assert!(classify_timestamp(CoreTimestampKind::Modified, "2026-W53-8") == TimestampOutcome::Unprobed);
    }
}
