//! Spreadsheets as mail-merge recipient lists via `craft-ods`, `craft-xls`, and `craft-xlsx`.

use std::collections::{BTreeMap, HashMap, HashSet};

use craft_sheet::{CellRef, Value};

pub const EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xls", "ods"];
pub const MAX_ROWS: usize = 100_000;
pub const MAX_COLS: usize = 1_000;
pub const MAX_CELL_CHARS: usize = 32_767;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Xlsx,
    Xls,
    Ods,
}

#[derive(Clone, Copy, Debug)]
pub enum Pick<'a> {
    Index(usize),
    Name(&'a str),
}

pub fn is_extension(ext: &str) -> bool {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    EXTENSIONS.contains(&ext.as_str())
}

pub fn detect(bytes: &[u8]) -> Option<Kind> {
    if craft_xls::is_xls(bytes) {
        return Some(Kind::Xls);
    }
    if bytes.starts_with(b"PK") {
        if let Ok(mut pkg) = craft_xlsx::Package::open(bytes, &craft_xlsx::Limits::default())
            && pkg.workbook().is_ok()
        {
            return Some(Kind::Xlsx);
        }
        if craft_ods::read(bytes, &craft_ods::Options::default()).is_ok() {
            return Some(Kind::Ods);
        }
    }
    None
}

pub fn sheet_names(bytes: &[u8]) -> Result<Vec<String>, String> {
    if craft_xls::is_xls(bytes) {
        let read = craft_xls::read(bytes).map_err(|e| e.to_string())?;
        return Ok(read.workbook.sheets.into_iter().map(|s| s.name).collect());
    }
    if let Ok(mut pkg) = craft_xlsx::Package::open(bytes, &craft_xlsx::Limits::default())
        && let Ok(wb) = pkg.workbook()
    {
        return Ok(wb.sheets.into_iter().map(|s| s.name).collect());
    }
    if let Ok(book) = craft_ods::read(bytes, &craft_ods::Options::default()) {
        return Ok(book.sheets.into_iter().map(|s| s.name).collect());
    }
    Err("not an Excel or OpenDocument spreadsheet".into())
}

pub fn read_rows(bytes: &[u8], pick: Pick<'_>) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    if craft_xls::is_xls(bytes) {
        let read = craft_xls::read(bytes).map_err(|e| e.to_string())?;
        let names: Vec<String> = read.workbook.sheets.iter().map(|s| s.name.clone()).collect();
        let i = resolve(&names, pick)?;
        let sheet = &read.workbook.sheets[i];
        // Each cell format's number format is parsed once, not once per cell.
        let formats: Vec<NumFmt> = read.workbook.formats.iter().take(MAX_XFS).map(|f| NumFmt::code(&f.number_format)).collect();
        let date_1904 = read.workbook.date_1904;
        let kind = |c: &craft_xls::Cell| match (&c.value, c.format.and_then(|f| formats.get(usize::from(f)))) {
            (Value::Number(n), Some(f)) => f.date_kind(*n),
            _ => None,
        };
        return Ok((names, cells_to_rows(&sheet.cells, |c| display(&c.value, kind(c), date_1904))));
    }
    if let Ok(mut pkg) = craft_xlsx::Package::open(bytes, &craft_xlsx::Limits::default())
        && let Ok(wb) = pkg.workbook()
    {
        let names: Vec<String> = wb.sheets.iter().map(|s| s.name.clone()).collect();
        let i = resolve(&names, pick)?;
        let strings = pkg.shared_strings().map_err(|e| e.to_string())?;
        let styles = pkg.styles().ok().flatten();
        let formats = styles.as_ref().map(xlsx_formats).unwrap_or_default();
        let mut grid: BTreeMap<(u32, u32), String> = BTreeMap::new();
        pkg.sheet(&wb.sheets[i], |row| {
            if (row.index as usize) < MAX_ROWS {
                for cell in &row.cells {
                    if (cell.at.col as usize) < MAX_COLS {
                        let value = cell.value.resolve(&strings, wb.date_1904);
                        let kind = match (&value, &cell.value) {
                            // A `t="d"` cell is shown as written, whatever its style: a date, a time, or both.
                            (Value::Number(_), craft_xlsx::CellValue::Date(text)) => {
                                Some(match (text.split(['T', ':']).next().is_some_and(|d| d.contains('-')), text.contains(':')) {
                                    (true, true) => DateKind::DateTime,
                                    (false, true) => DateKind::Time,
                                    _ => DateKind::Date,
                                })
                            }
                            (Value::Number(n), _) => formats.get(cell.style as usize).and_then(|f| f.date_kind(*n)),
                            _ => None,
                        };
                        let s = match (&value, &cell.value, kind) {
                            // A `t="d"` cell whose day its month does not have, such as 2024-02-31, or
                            // whose time is not [`iso_time_text`] stays unread instead of reading as
                            // the nearest date or time.
                            (Value::Number(_), craft_xlsx::CellValue::Date(text), Some(_))
                                if !date_part_exists(text) || offset_and_z(text) || time_part(text).is_some_and(|time| !iso_time_text(time)) =>
                            {
                                String::new()
                            }
                            // A `t="d"` cell whose time has an offset keeps its text with the offset.
                            (Value::Number(_), craft_xlsx::CellValue::Date(text), Some(_))
                                if time_part(text).is_some_and(|time| time.contains(['+', '-'])) =>
                            {
                                clamp_cell(text.clone())
                            }
                            // A `t="d"` cell whose serial has no calendar day, such as 1900-02-29,
                            // keeps its text.
                            (Value::Number(n), craft_xlsx::CellValue::Date(text), Some(kind)) => {
                                serial_date(*n, wb.date_1904, kind).unwrap_or_else(|| clamp_cell(text.clone()))
                            }
                            // A `t="d"` cell the workbook's date system cannot hold, such as a date
                            // before 1904 in the 1904 system, keeps its text.
                            // A time alone that the reader does not convert, such as one with a
                            // negative offset, keeps its text too.
                            (Value::Empty, craft_xlsx::CellValue::Date(text), _) if iso_date_text(text) || iso_time_alone(text) => {
                                clamp_cell(text.clone())
                            }
                            _ => display(&value, kind, wb.date_1904),
                        };
                        if !s.is_empty() {
                            grid.insert((cell.at.row, cell.at.col), s);
                        }
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        return Ok((names, grid_to_rows(&grid)));
    }
    if let Ok(book) = craft_ods::read(bytes, &craft_ods::Options::default()) {
        let names: Vec<String> = book.sheets.iter().map(|s| s.name.clone()).collect();
        let i = resolve(&names, pick)?;
        let sheet = &book.sheets[i];
        let rows = cells_to_rows(&sheet.cells, ods_value);
        return Ok((names, rows));
    }
    Err("not an Excel or OpenDocument spreadsheet".into())
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn xls_fixture(sheets: &[(&str, Vec<Vec<String>>)]) -> Result<Vec<u8>, String> {
    craft_xls::testing::workbook(sheets).map_err(|e| e.to_string())
}

pub fn field_names(row: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(row.len());
    let mut taken: HashSet<String> = HashSet::with_capacity(row.len());
    let mut next: HashMap<String, usize> = HashMap::new();
    for (i, h) in row.iter().enumerate() {
        let base = match h.trim() {
            "" => format!("Column {}", i + 1),
            t => t.to_string(),
        };
        let key = base.to_ascii_lowercase();
        if taken.insert(key.clone()) {
            out.push(base);
        } else {
            let mut n = next.get(&key).copied().unwrap_or(2);
            loop {
                let candidate = format!("{base} {n}");
                let ck = candidate.to_ascii_lowercase();
                if taken.insert(ck) {
                    next.insert(key, n + 1);
                    out.push(candidate);
                    break;
                }
                n += 1;
            }
        }
    }
    out
}

fn resolve(names: &[String], pick: Pick<'_>) -> Result<usize, String> {
    match pick {
        Pick::Index(i) => (i < names.len()).then_some(i).ok_or_else(|| "no such sheet".into()),
        Pick::Name(want) => names
            .iter()
            .position(|n| n == want)
            .or_else(|| names.iter().position(|n| n.eq_ignore_ascii_case(want)))
            .ok_or_else(|| format!("no sheet named `{want}`")),
    }
}

fn clamp_cell(mut s: String) -> String {
    if s.chars().count() > MAX_CELL_CHARS {
        s = s.chars().take(MAX_CELL_CHARS).collect();
    }
    s
}

fn format_value(v: &Value) -> String {
    match v {
        Value::Empty => String::new(),
        Value::Text(s) => clamp_cell(s.to_string()),
        Value::Number(n) => {
            if n.is_finite() {
                number(*n)
            } else {
                String::new()
            }
        }
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Error(e) => e.to_string(),
    }
}

/// A cell's display string: a number whose format shows a date or time in ISO 8601 form, anything
/// else as [`format_value`] gives it.
fn display(v: &Value, kind: Option<DateKind>, date_1904: bool) -> String {
    match (v, kind) {
        (Value::Number(n), Some(kind)) => serial_date(*n, date_1904, kind).unwrap_or_else(|| format_value(v)),
        _ => format_value(v),
    }
}

/// Whether `text` is an ISO 8601 date, with or without a time, in any year: its day exists in its
/// month and year, or it is 1900-02-29, which Excel counts as a day, and
/// `craft_xlsx::iso_date_serial` accepts it with its year replaced by 2000. A trailing `Z` is
/// dropped first, as `craft_xlsx::iso_date_serial` drops it. A time after `T` must be
/// [`iso_time_text`], and `craft_xlsx::iso_date_serial` reads it without its offset, since it
/// does not read a `-` offset.
fn iso_date_text(text: &str) -> bool {
    !offset_and_z(text)
        && text.trim().trim_end_matches('Z').split_once('-').is_some_and(|(year, rest)| {
            let checked = match rest.split_once('T') {
                Some((date, time)) => iso_time_text(time).then(|| format!("2000-{date}T{}", time.split(['+', '-']).next().unwrap_or(time))),
                None => Some(format!("2000-{rest}")),
            };
            !year.is_empty()
                && year.bytes().all(|b| b.is_ascii_digit())
                && day_in_month(year, rest)
                && checked.is_some_and(|checked| craft_xlsx::iso_date_serial(&checked, false).is_some())
        })
}

/// Whether `time` is written as `hh:mm` or `hh:mm:ss` with an optional fraction of a second,
/// then an optional `+hh:mm`, `+hhmm`, `+hh`, `-hh:mm`, `-hhmm` or `-hh` offset whose hours are
/// 00 to 23 and minutes 00 to 59, and nothing else.
fn iso_time_text(time: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (clock, offset) = match time.split_once(['+', '-']) {
        Some((clock, offset)) => (clock, Some(offset)),
        None => (time, None),
    };
    let offset_ok = offset.is_none_or(|o| {
        let (h, m) = match o.split_once(':') {
            Some((h, m)) if m.len() == 2 => (h, m),
            Some(_) => return false,
            // A compact offset is four ASCII digits; anything else of that length is rejected
            // here rather than split, since a split could fall inside a multi-byte character.
            None if o.len() == 4 && digits(o) => o.split_at(2),
            None => (o, "00"),
        };
        h.len() == 2 && digits(h) && digits(m) && h < "24" && m < "60"
    });
    // A clock field of ASCII digits whose value is below `limit`.
    let field = |s: &str, limit: u32| s.len() == 2 && digits(s) && s.parse::<u32>().is_ok_and(|n| n < limit);
    let mut parts = clock.split(':');
    let (Some(h), Some(m)) = (parts.next(), parts.next()) else {
        return false;
    };
    let seconds_ok = parts.next().is_none_or(|s| match s.split_once('.') {
        Some((whole, fraction)) => field(whole, 60) && digits(fraction),
        None => field(s, 60),
    });
    offset_ok && field(h, 24) && field(m, 60) && seconds_ok && parts.next().is_none()
}

/// Whether the date in a `t="d"` cell's text, if it has one, names a day its month and year have
/// (1900-02-29 included, as in [`day_in_month`]). A time alone has no date and passes; a `T`
/// needs a date before it.
fn date_part_exists(text: &str) -> bool {
    let text = text.trim().trim_end_matches('Z');
    let date = text.split('T').next().unwrap_or(text);
    if !text.contains('T') && (!date.contains('-') || date.contains(':')) {
        return true;
    }
    text.split_once('-').is_some_and(|(year, rest)| !year.is_empty() && year.bytes().all(|b| b.is_ascii_digit()) && day_in_month(year, rest))
}

/// The time in a `t="d"` cell's text, without a trailing `Z`: what follows `T`, or the whole text
/// when it has a `:` and no `T`, as `craft_xlsx::iso_date_serial` splits it.
fn time_part(text: &str) -> Option<&str> {
    let text = text.trim().trim_end_matches('Z');
    match text.split_once('T') {
        Some((_, time)) => Some(time),
        None if text.contains(':') => Some(text),
        None => None,
    }
}

/// Whether a `t="d"` cell's time has both a numeric offset and a trailing `Z`, such as
/// `13:45:00+02:00Z`, which is not ISO 8601.
fn offset_and_z(text: &str) -> bool {
    text.trim().ends_with('Z') && time_part(text).is_some_and(|time| time.contains(['+', '-']))
}

/// Whether a `t="d"` cell's text is a time alone, without a date or `T`, that
/// [`iso_time_text`] accepts.
fn iso_time_alone(text: &str) -> bool {
    let text = text.trim();
    !text.contains('T') && !offset_and_z(text) && time_part(text).is_some_and(|time| time == text.trim_end_matches('Z') && iso_time_text(time))
}

/// Whether the `MM-DD` at the start of `rest` names a day that `year` (ASCII digits) has.
fn day_in_month(year: &str, rest: &str) -> bool {
    let Some((month, day)) = rest.split(['T', ' ']).next().and_then(|md| md.split_once('-')) else {
        return false;
    };
    let (Ok(month), Ok(day)) = (month.parse::<u32>(), day.parse::<u32>()) else {
        return false;
    };
    // The last four digits give the year modulo 10,000, which decides the leap year.
    let y = year[year.len().saturating_sub(4)..].parse::<u32>().unwrap_or(0);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = match month {
        2 if leap || year.trim_start_matches('0') == "1900" => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=last).contains(&day)
}

/// A number as a spreadsheet shows it in General format: up to 15 significant digits, no
/// trailing zeros.
fn number(x: f64) -> String {
    if !x.is_finite() {
        return x.to_string();
    }
    // Whole numbers keep every digit the stored value has, so identifiers such as account
    // numbers are unchanged. From 1E21 on they are written as the shortest exponent that reads
    // back as the same value.
    if x.fract() == 0.0 {
        // `+ 0.0` turns negative zero into positive zero, which would print as "-0".
        return if x.abs() < 1e21 { format!("{:.0}", x + 0.0) } else { format!("{x:E}") };
    }
    let rounded: f64 = format!("{x:.14e}").parse().unwrap_or(x);
    if rounded.abs() >= 1e15 || rounded.abs() < 1e-9 { format!("{rounded:E}") } else { rounded.to_string() }
}

/// Most cell formats read from an `.xlsx` styles part.
const MAX_XFS: usize = 65_536;

/// Longest format code read, in characters; Excel's own limit is 255. A longer code reads as
/// General.
const MAX_FORMAT_CODE: usize = 255;

/// The number format of each `.xlsx` cell format (`cellXfs`, by a cell's `s`): its custom format
/// code, else its built-in format. Each custom code is parsed once, however many cell formats
/// name it.
fn xlsx_formats(styles: &craft_xlsx::Styles) -> Vec<NumFmt> {
    let custom: HashMap<u32, NumFmt> = styles.num_fmts.iter().map(|(id, code)| (*id, NumFmt::code(code))).collect();
    styles.cell_xfs.iter().take(MAX_XFS).map(|xf| custom.get(&xf.num_fmt_id).cloned().unwrap_or(NumFmt::Builtin(xf.num_fmt_id))).collect()
}

/// A cell's number format: a built-in format (ECMA-376 Part 1 §18.8.30) or the parsed numeric
/// sections of a format code (at most three: positive, negative and zero, or conditional).
#[derive(Clone, Debug)]
enum NumFmt {
    Builtin(u32),
    Code(Vec<Section>),
}

/// One parsed section of a format code: its leading condition, if any, and whether it shows a
/// date or time.
#[derive(Clone, Copy, Debug)]
struct Section {
    condition: Option<Condition>,
    kind: Option<DateKind>,
}

impl NumFmt {
    /// A format code parsed into its sections. A code longer than [`MAX_FORMAT_CODE`] characters
    /// reads as General.
    fn code(code: &str) -> NumFmt {
        if code.chars().nth(MAX_FORMAT_CODE).is_some() {
            return NumFmt::Builtin(0);
        }
        let sections = format_sections(code);
        NumFmt::Code(sections[..sections.len().min(3)].iter().map(|s| Section { condition: section_condition(s), kind: custom_date(s) }).collect())
    }

    /// Whether the format shows `value` as a date, a time or an elapsed time.
    fn date_kind(&self, value: f64) -> Option<DateKind> {
        match self {
            NumFmt::Builtin(id) => builtin_date(*id, value),
            NumFmt::Code(sections) => format_section(sections, value).and_then(|s| s.kind),
        }
    }
}

/// Whether a number format shows a date, a time, both, or an elapsed time (`[h]`, `[m]`, `[s]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DateKind {
    Date,
    Time,
    DateTime,
    Elapsed(Elapsed),
}

/// The unit an elapsed-time format counts the whole duration in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Elapsed {
    Hours,
    Minutes,
    Seconds,
}

/// The built-in number formats (ECMA-376 Part 1 §18.8.30) that show dates or times.
///
/// Formats 34, 35, 52, 53, 55 and 56 are dates in some East Asian locales and times in others,
/// and a workbook does not record which. For those, a number under 1 reads as a time, a whole
/// number as a date, and any other number as a date and time.
fn builtin_date(id: u32, value: f64) -> Option<DateKind> {
    match id {
        34 | 35 | 52 | 53 | 55 | 56 if value < 1.0 => Some(DateKind::Time),
        34 | 35 | 52 | 53 | 55 | 56 if value.fract() == 0.0 => Some(DateKind::Date),
        34 | 35 | 52 | 53 | 55 | 56 => Some(DateKind::DateTime),
        // 32 and 33 are the East Asian time formats.
        14..=17 | 27..=31 | 36 | 50 | 51 | 54 | 57 | 58 => Some(DateKind::Date),
        18..=21 | 32 | 33 | 45 | 47 => Some(DateKind::Time),
        46 => Some(DateKind::Elapsed(Elapsed::Hours)),
        22 => Some(DateKind::DateTime),
        _ => None,
    }
}

/// The sections of a format code, split at `;` outside quotes, brackets, escapes and the
/// character after `_` or `*` padding.
fn format_sections(code: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut bracket, mut escaped) = (0, false, false, false);
    for (i, c) in code.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if !quoted => escaped = true,
            '_' | '*' if !quoted && !bracket => escaped = true,
            '"' if !bracket => quoted = !quoted,
            '[' if !quoted => bracket = true,
            ']' if !quoted => bracket = false,
            ';' if !quoted && !bracket => {
                out.push(code.get(start..i).unwrap_or_default());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(code.get(start..).unwrap_or_default());
    out
}

/// A section's leading condition, such as `[>=40000]`.
#[derive(Clone, Copy, Debug)]
struct Condition {
    op: &'static str,
    limit: f64,
}

impl Condition {
    /// Whether `value` meets the condition.
    fn holds(self, value: f64) -> bool {
        match self.op {
            "<=" => value <= self.limit,
            ">=" => value >= self.limit,
            "<>" => value != self.limit,
            "<" => value < self.limit,
            ">" => value > self.limit,
            _ => value == self.limit,
        }
    }
}

/// A section's leading condition (`[>=40000]`); `None` when it has none.
fn section_condition(section: &str) -> Option<Condition> {
    // The condition may follow other leading brackets, such as a color.
    let mut rest = section.trim_start();
    let inner = loop {
        let (inner, after) = rest.strip_prefix('[')?.split_once(']')?;
        if inner.starts_with(['<', '>', '=']) {
            break inner;
        }
        rest = after.trim_start();
    };
    let (op, rest) = ["<=", ">=", "<>", "<", ">", "="].iter().find_map(|op| inner.strip_prefix(op).map(|r| (*op, r)))?;
    let limit: f64 = rest.trim().parse().ok()?;
    Some(Condition { op, limit })
}

/// The section of a format code's numeric sections that shows `value` (§18.8.31): the first
/// section whose condition holds, else the first without one, else none; with no conditions, the
/// positive, negative and zero sections in that order.
fn format_section(sections: &[Section], value: f64) -> Option<&Section> {
    if sections.iter().any(|s| s.condition.is_some()) {
        return sections.iter().find(|s| s.condition.is_some_and(|c| c.holds(value))).or_else(|| sections.iter().find(|s| s.condition.is_none()));
    }
    let i = if value < 0.0 && sections.len() > 1 {
        1
    } else if value == 0.0 && sections.len() > 2 {
        2
    } else {
        0
    };
    sections.get(i)
}

/// Whether a format section shows a date or time: without quoted text, escaped characters,
/// `[…]` (colors, locales, conditions) and `_x` / `*x` padding, it has `d` or `y` (date), `h`,
/// `s`, `AM/PM` or `A/P` (time), or `m` alone (a month). `[h]`, `[m]` or `[s]` makes it an elapsed time.
fn custom_date(code: &str) -> Option<DateKind> {
    let mut plain = String::new();
    let mut elapsed = None;
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match c {
            ';' => break,
            '"' => {
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                }
                // Skipped text still separates the tokens on either side of it.
                plain.push(' ');
            }
            '[' => {
                let mut inner = String::new();
                for q in chars.by_ref() {
                    if q == ']' {
                        break;
                    }
                    inner.extend(q.to_lowercase());
                }
                let unit = match inner.chars().next() {
                    Some('h') => Some(Elapsed::Hours),
                    Some('m') => Some(Elapsed::Minutes),
                    Some('s') => Some(Elapsed::Seconds),
                    _ => None,
                };
                if elapsed.is_none() && inner.chars().all(|q| inner.starts_with(q)) {
                    elapsed = unit;
                }
                plain.push(' ');
            }
            '\\' | '_' | '*' => {
                chars.next();
                plain.push(' ');
            }
            c => plain.extend(c.to_lowercase()),
        }
    }
    let has = |c: char| plain.contains(c);
    // `mmm` and longer always show a month; `e` and `ee` show a year, except as the exponent of a
    // number format such as `0.00E+00`.
    let runs: Vec<&str> = plain.split(|c: char| !c.is_alphabetic()).filter(|r| !r.is_empty()).collect();
    let month_name = plain.split(|c: char| c != 'm').any(|r| r.len() >= 3);
    let era_year = !has('0') && !has('#') && !has('?') && runs.iter().any(|r| r.len() <= 2 && r.bytes().all(|b| b == b'e'));
    let date = has('d') || has('y') || month_name || era_year;
    // `AM/PM` and `A/P` show the half of the day, a time.
    let time = has('h') || has('s') || plain.contains("am/pm") || plain.contains("a/p");
    if let (Some(unit), false) = (elapsed, date) {
        return Some(DateKind::Elapsed(unit));
    }
    match (date, time) {
        (true, true) => Some(DateKind::DateTime),
        (true, false) => Some(DateKind::Date),
        (false, true) => Some(DateKind::Time),
        (false, false) if has('m') && !has('0') && !has('#') => Some(DateKind::Date),
        _ => None,
    }
}

/// A serial date-time (days since the workbook's epoch) in ISO 8601 form.
fn serial_date(serial: f64, date1904: bool, kind: DateKind) -> Option<String> {
    // Day 2958465 is 9999-12-31.
    if !serial.is_finite() || !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    let mut days = serial.floor() as i64;
    // Day 60 of the 1900 system is 29 February 1900, which never was, even when its time of day
    // rounds up into the next day.
    if !date1904 && days == 60 && matches!(kind, DateKind::Date | DateKind::DateTime) {
        return None;
    }
    // The time of day to the millisecond.
    let mut ms = ((serial - serial.floor()) * 86_400_000.0).round() as i64;
    // A time that rounds up to midnight moves to the next day; a date alone stays on its day.
    if ms >= 86_400_000 {
        ms -= 86_400_000;
        if kind != DateKind::Date {
            days += 1;
        }
    }
    let (secs, millis) = (ms / 1000, ms % 1000);
    // Day 60 of the 1900 system is 29 February 1900, which never was.
    if !date1904 && days == 60 && matches!(kind, DateKind::Date | DateKind::DateTime) {
        return None;
    }
    // Days from 1970-01-01. The 1900 system counts a 29 February 1900 that never was, so days
    // before it start a day later.
    let epoch = if date1904 {
        -24_107
    } else if days < 60 {
        -25_568
    } else {
        -25_569
    };
    // Seconds appear when they are not zero, with their fraction when it is not zero.
    let clock = |secs: i64| {
        let (h, mi, s) = (secs / 3600, secs / 60 % 60, secs % 60);
        if millis != 0 {
            let fraction = format!("{millis:03}");
            format!("{h:02}:{mi:02}:{s:02}.{}", fraction.trim_end_matches('0'))
        } else if s == 0 {
            format!("{h:02}:{mi:02}")
        } else {
            format!("{h:02}:{mi:02}:{s:02}")
        }
    };
    if let DateKind::Elapsed(unit) = kind {
        // The whole duration in the format's largest unit, with at least two digits, as the
        // hours of `clock` have, whatever the format's own layout.
        let total = days.saturating_mul(86_400).saturating_add(secs);
        return Some(match unit {
            Elapsed::Hours => clock(total),
            Elapsed::Minutes if total % 60 == 0 && millis == 0 => format!("{:02}", total / 60),
            Elapsed::Minutes => format!("{:02}:{}", total / 60, clock(total % 60).trim_start_matches("00:00:")),
            Elapsed::Seconds if millis == 0 => format!("{total:02}"),
            Elapsed::Seconds => format!("{total:02}.{}", format!("{millis:03}").trim_end_matches('0')),
        });
    }
    let (y, m, d) = civil(days + epoch);
    if y > 9999 {
        return None;
    }
    let time = clock(secs);
    Some(match kind {
        DateKind::Date => format!("{y:04}-{m:02}-{d:02}"),
        DateKind::Time | DateKind::Elapsed(_) => time,
        DateKind::DateTime => format!("{y:04}-{m:02}-{d:02} {time}"),
    })
}

/// Days since 1970-01-01 to a proleptic Gregorian (year, month, day). The serial guard in
/// [`serial_date`] keeps the day inside chrono's range.
fn civil(z: i64) -> (i64, i64, i64) {
    use chrono::Datelike;
    match i32::try_from(z + 719_163).ok().and_then(chrono::NaiveDate::from_num_days_from_ce_opt) {
        Some(d) => (i64::from(d.year()), i64::from(d.month()), i64::from(d.day())),
        None => (1970, 1, 1),
    }
}

/// An OpenDocument cell's display string, from `office:value-type`: floats from `office:value`,
/// dates and times from `office:date-value` / `office:time-value` in ISO 8601 form (`yyyy-mm-dd`,
/// `yyyy-mm-dd hh:mm[:ss]`, `hh:mm[:ss]`), booleans as `TRUE`/`FALSE`, and strings, percentages
/// and currencies as the cell's text (their value when the text is blank). A value that does not
/// parse falls back to the text. A covered cell under a merged cell is blank.
///
/// A float merges its value, not the text its number format shows: a ZIP code `01234` shown
/// through the format `00000` merges as `1234`, and `1,234` shown with a thousands separator
/// merges as `1234`.
fn ods_value(c: &craft_ods::Cell) -> String {
    use craft_ods::ValueType as T;
    if c.covered {
        return String::new();
    }
    let typed = match (c.value_type, c.raw.as_deref().map(str::trim)) {
        (Some(T::Float | T::Boolean), Some(_)) => c.value().map(|v| ods_format(&v)),
        (Some(T::Date), Some(v)) => iso_datetime(v),
        (Some(T::Time), Some(v)) => iso_time(v),
        (Some(T::Percentage | T::Currency | T::String), Some(_)) if c.text.is_empty() => c.value().map(|v| ods_format(&v)),
        _ => None,
    };
    typed.map(clamp_cell).unwrap_or_else(|| clamp_cell(c.text.clone()))
}

/// An OpenDocument value as [`format_value`] gives it, except that a number keeps every digit of
/// its stored value: a whole number under 1E21 without a fraction, anything else as the shortest
/// text that reads back as the same value. Excel's 15-digit display rounding is not applied.
fn ods_format(v: &Value) -> String {
    match v {
        Value::Number(n) if n.is_finite() => {
            if n.fract() == 0.0 && n.abs() < 1e21 {
                format!("{:.0}", n + 0.0)
            } else {
                format!("{n}")
            }
        }
        _ => format_value(v),
    }
}

/// An ISO 8601 date or date-time (`2024-03-05`, `2024-03-05T13:45:00.000`) as `yyyy-mm-dd`,
/// with ` hh:mm[:ss]` when the time isn't midnight. `None` unless the whole value is a valid
/// calendar date and clock time.
fn iso_datetime(v: &str) -> Option<String> {
    use chrono::Datelike;
    let v = v.trim();
    let (date, time) = match v.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (v, None),
    };
    // A date alone may carry a zone (`Z` or `±hh:mm`), which is left out.
    let date = match (time, date.strip_suffix('Z')) {
        (None, Some(d)) => d,
        (None, None) if date.len() > 6 && date.get(date.len() - 6..).is_some_and(|z| z.starts_with(['+', '-']) && z.get(3..4) == Some(":")) => {
            zone_offset(date.get(date.len() - 5..)?)?;
            date.get(..date.len() - 6)?
        }
        _ => date,
    };
    let date = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let mut out = format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day());
    if let Some(time) = time {
        let (clock, fraction) = clock_time(time)?;
        if clock != chrono::NaiveTime::MIN || !fraction.is_empty() {
            out.push(' ');
            out.push_str(&hh_mm((clock, fraction)));
        }
    }
    Some(out)
}

/// A clock time `hh:mm[:ss[.s…]]` with an optional `Z` or `±hh:mm` zone (one, not both), which is
/// left out. The seconds' fraction comes back as its digits as written, trailing zeros dropped,
/// so a fraction finer than a nanosecond is kept.
fn clock_time(t: &str) -> Option<(chrono::NaiveTime, String)> {
    let t = match (t.strip_suffix('Z'), t.rfind(['+', '-'])) {
        (Some(t), _) => t,
        (None, Some(i)) => {
            zone_offset(t.get(i + 1..)?)?;
            t.get(..i)?
        }
        (None, None) => t,
    };
    let (clock, fraction) = match t.split_once('.') {
        // A fraction needs whole seconds before it.
        Some((t, frac)) => {
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (chrono::NaiveTime::parse_from_str(t, "%H:%M:%S").ok()?, frac.trim_end_matches('0'))
        }
        None => (chrono::NaiveTime::parse_from_str(t, "%H:%M:%S").or_else(|_| chrono::NaiveTime::parse_from_str(t, "%H:%M")).ok()?, ""),
    };
    // A leap second (`23:59:60`) is not a time a cell holds.
    (chrono::Timelike::nanosecond(&clock) < 1_000_000_000).then(|| (clock, fraction.to_string()))
}

/// A zone offset's `hh:mm`, two digits each and at most `14:00` as XML Schema allows.
fn zone_offset(z: &str) -> Option<()> {
    use chrono::Timelike;
    let two_digit = z.len() == 5 && z.bytes().enumerate().all(|(i, b)| if i == 2 { b == b':' } else { b.is_ascii_digit() });
    if !two_digit {
        return None;
    }
    let z = chrono::NaiveTime::parse_from_str(z, "%H:%M").ok()?;
    (z.hour() < 14 || (z.hour() == 14 && z.minute() == 0)).then_some(())
}

/// `hh:mm`, with `:ss` when the seconds aren't zero and their fraction when it isn't.
fn hh_mm((t, fraction): (chrono::NaiveTime, String)) -> String {
    use chrono::Timelike;
    let (h, m, s) = (t.hour(), t.minute(), t.second());
    if !fraction.is_empty() {
        format!("{h:02}:{m:02}:{s:02}.{fraction}")
    } else if s == 0 {
        format!("{h:02}:{m:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

/// An ISO 8601 duration (`PT13H45M00S`, `P1DT2H`, `-PT1H`) or clock time (`13:45[:00]`) as
/// `hh:mm[:ss]`, a duration's days counted as hours and a negative one with a leading `-`.
/// `None` for anything else, years and months included.
fn iso_time(v: &str) -> Option<String> {
    let t = v.trim();
    let (negative, t) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t),
    };
    let Some(t) = t.strip_prefix('P') else {
        return if negative { None } else { clock_time(t).map(hh_mm) };
    };
    let (days, t, has_t) = match t.split_once('T') {
        Some((days, time)) => (days, time, true),
        None => (t, "", false),
    };
    // A `T` needs a time after it.
    if has_t && t.is_empty() {
        return None;
    }
    let mut any = !days.is_empty();
    let days: u64 = if days.is_empty() { 0 } else { days.strip_suffix('D')?.parse().ok()? };
    let (mut h, mut m, mut s) = (0u64, 0u64, 0u64);
    // The seconds' fraction digits, kept as written.
    let mut fraction = String::new();
    let mut num = String::new();
    // Units come in the order H, M, S, each at most once.
    let mut next_unit = 0;
    for c in t.chars() {
        let unit = match c {
            'H' => 1,
            'M' => 2,
            'S' => 3,
            '0'..='9' | '.' if num.len() < 20 => {
                num.push(c);
                continue;
            }
            _ => return None,
        };
        if unit <= next_unit {
            return None;
        }
        next_unit = unit;
        let n = std::mem::take(&mut num);
        match unit {
            1 => h = n.parse().ok()?,
            2 => m = n.parse().ok()?,
            _ => {
                let (whole, frac) = n.split_once('.').unwrap_or((&n, ""));
                if whole.is_empty() || (n.contains('.') && frac.is_empty()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                s = whole.parse().ok()?;
                fraction = frac.trim_end_matches('0').to_string();
            }
        }
        any = true;
    }
    if !any || !num.is_empty() {
        return None;
    }
    // A duration too long to count in hours is not a time.
    m = m.checked_add(s / 60)?;
    s %= 60;
    h = h.checked_add(m / 60)?.checked_add(days.checked_mul(24)?)?;
    m %= 60;
    let sign = if negative && ((h, m, s) != (0, 0, 0) || !fraction.is_empty()) { "-" } else { "" };
    Some(if !fraction.is_empty() {
        format!("{sign}{h:02}:{m:02}:{s:02}.{fraction}")
    } else if s == 0 {
        format!("{sign}{h:02}:{m:02}")
    } else {
        format!("{sign}{h:02}:{m:02}:{s:02}")
    })
}

fn cells_to_rows<C>(cells: &BTreeMap<CellRef, C>, fmt: impl Fn(&C) -> String) -> Vec<Vec<String>> {
    let mut grid: BTreeMap<(u32, u32), String> = BTreeMap::new();
    for (r, c) in cells {
        if (r.row as usize) < MAX_ROWS && (r.col as usize) < MAX_COLS {
            let s = fmt(c);
            if !s.is_empty() {
                grid.insert((r.row, r.col), s);
            }
        }
    }
    grid_to_rows(&grid)
}

fn grid_to_rows(grid: &BTreeMap<(u32, u32), String>) -> Vec<Vec<String>> {
    let mut by_row: BTreeMap<u32, BTreeMap<u32, String>> = BTreeMap::new();
    for ((r, c), v) in grid {
        by_row.entry(*r).or_default().insert(*c, v.clone());
    }
    by_row
        .into_values()
        .filter_map(|cols| {
            let last = *cols.keys().next_back()?;
            let mut row = vec![String::new(); (last as usize) + 1];
            for (c, v) in cols {
                row[c as usize] = v;
            }
            Some(row)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const DOC_RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    /// An `.xlsx` with one sheet of `rows` and a styles part with `num_fmts` and `xfs`.
    fn styled_workbook(rows: &str, num_fmts: &str, xfs: &str) -> Vec<u8> {
        workbook_with(rows, num_fmts, xfs, "")
    }

    /// [`styled_workbook`] with `book_pr` (such as `<workbookPr date1904="1"/>`) in the workbook part.
    fn workbook_with(rows: &str, num_fmts: &str, xfs: &str, book_pr: &str) -> Vec<u8> {
        let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#;
        let root = format!(
            r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{DOC_RELS}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        );
        let book = format!(
            r#"<workbook xmlns="{MAIN}" xmlns:r="{DOC_RELS}">{book_pr}<sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#
        );
        let book_rels = format!(
            r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{DOC_RELS}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{DOC_RELS}/styles" Target="styles.xml"/></Relationships>"#
        );
        let sheet = format!(r#"<worksheet xmlns="{MAIN}"><sheetData>{rows}</sheetData></worksheet>"#);
        let styles = format!(r#"<styleSheet xmlns="{MAIN}"><numFmts>{num_fmts}</numFmts><cellXfs>{xfs}</cellXfs></styleSheet>"#);
        craft_xlsx::testing::zip(&[
            ("[Content_Types].xml", types.as_bytes()),
            ("_rels/.rels", root.as_bytes()),
            ("xl/workbook.xml", book.as_bytes()),
            ("xl/_rels/workbook.xml.rels", book_rels.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            ("xl/styles.xml", styles.as_bytes()),
        ])
        .expect("test workbook")
    }

    #[test]
    fn xlsx_dates_and_times_read_as_iso_dates() {
        let rows = r#"<row r="1"><c r="A1" s="1"><v>45356</v></c><c r="B1" s="2"><v>45356.5729166667</v></c><c r="C1" s="3"><v>0.5</v></c><c r="D1"><v>0.30000000000000004</v></c><c r="E1" t="d"><v>2024-03-05T13:45:00</v></c><c r="F1" t="d"><v>2024-03-05</v></c><c r="G1"><v>45356</v></c></row>"#;
        let book = styled_workbook(
            rows,
            r#"<numFmt numFmtId="164" formatCode="yyyy/mm/dd\ hh:mm"/>"#,
            r#"<xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/><xf numFmtId="20"/>"#,
        );
        let (_, rows) = read_rows(&book, Pick::Index(0)).unwrap();
        assert_eq!(rows, [["2024-03-05", "2024-03-05 13:45", "12:00", "0.3", "2024-03-05 13:45", "2024-03-05", "45356"]]);
    }

    #[test]
    fn number_formats_that_show_dates() {
        assert_eq!(custom_date("yyyy-mm-dd"), Some(DateKind::Date));
        assert_eq!(custom_date("h:mm:ss"), Some(DateKind::Time));
        assert_eq!(custom_date("m/d/yy h:mm"), Some(DateKind::DateTime));
        assert_eq!(custom_date("mmm"), Some(DateKind::Date));
        // An AM/PM marker shows a time, even with no hour or second in the code.
        assert_eq!(custom_date("AM/PM"), Some(DateKind::Time));
        assert_eq!(custom_date("A/P"), Some(DateKind::Time));
        assert_eq!(NumFmt::code("AM/PM").date_kind(0.75).and_then(|k| serial_date(0.75, false, k)).as_deref(), Some("18:00"));
        assert_eq!(custom_date(r#"0.00" days""#), None);
        assert_eq!(custom_date("General"), None);
        assert_eq!(builtin_date(22, 1.0), Some(DateKind::DateTime));
        assert_eq!(serial_date(1.0, true, DateKind::Date).as_deref(), Some("1904-01-02"));
        assert_eq!(serial_date(59.0, false, DateKind::Date).as_deref(), Some("1900-02-28"));
        assert_eq!(serial_date(61.0, false, DateKind::Date).as_deref(), Some("1900-03-01"));
        assert_eq!(number(1.0 / 3.0), "0.333333333333333");
        assert_eq!(number(1_000_000_000_000_001.0), "1000000000000001");
        assert_eq!(number(10_000_000_000_000_002.0), "10000000000000002");
    }

    #[test]
    fn elapsed_times_bounds_and_sections() {
        assert_eq!(custom_date("[h]:mm:ss"), Some(DateKind::Elapsed(Elapsed::Hours)));
        assert_eq!(serial_date(1.5, false, DateKind::Elapsed(Elapsed::Hours)).as_deref(), Some("36:00"));
        assert_eq!(custom_date("[mm]"), Some(DateKind::Elapsed(Elapsed::Minutes)));
        assert_eq!(serial_date(0.5, false, DateKind::Elapsed(Elapsed::Minutes)).as_deref(), Some("720"));
        assert_eq!(custom_date("[s]"), Some(DateKind::Elapsed(Elapsed::Seconds)));
        assert_eq!(serial_date(0.5, false, DateKind::Elapsed(Elapsed::Seconds)).as_deref(), Some("43200"));
        assert_eq!(builtin_date(46, 1.0), Some(DateKind::Elapsed(Elapsed::Hours)));
        // 2957003 is 9999-12-31 in the 1904 system; the next day is not a date.
        assert_eq!(serial_date(2_957_003.0, true, DateKind::Date).as_deref(), Some("9999-12-31"));
        assert_eq!(serial_date(2_957_004.0, true, DateKind::Date), None);
        assert_eq!(serial_date(60.0, false, DateKind::Date), None);
        assert_eq!(serial_date(0.5 + 0.5 / 86_400.0, false, DateKind::Time).as_deref(), Some("12:00:00.5"));
        assert_eq!(serial_date(0.5 + 30.25 / 86_400.0, false, DateKind::Elapsed(Elapsed::Minutes)).as_deref(), Some("720:30.25"));
        assert_eq!(serial_date(45_356.999_999_999_9, false, DateKind::Date).as_deref(), Some("2024-03-05"));
        assert_eq!(serial_date(45_356.999_999_999_9, false, DateKind::DateTime).as_deref(), Some("2024-03-06 00:00"));
        assert_eq!(builtin_date(32, 1.0), Some(DateKind::Time));
        assert_eq!(builtin_date(57, 1.0), Some(DateKind::Date));
        assert_eq!(NumFmt::code("[Red][>=40000]yyyy-mm-dd;0").date_kind(12.0), None);
        assert_eq!(NumFmt::code("[Red][>=40000]yyyy-mm-dd;0").date_kind(45356.0), Some(DateKind::Date));
        // The section that shows the value decides.
        assert_eq!(NumFmt::code("[>=40000]yyyy-mm-dd;0").date_kind(45356.0), Some(DateKind::Date));
        assert_eq!(NumFmt::code("[>=40000]yyyy-mm-dd;0").date_kind(12.0), None);
        assert_eq!(NumFmt::code("0;yyyy-mm-dd").date_kind(5.0), None);
        assert_eq!(NumFmt::code(r#""a;b"yyyy"#).date_kind(5.0), Some(DateKind::Date));
    }

    #[test]
    fn east_asian_built_ins_read_by_value() {
        // Dates in some East Asian locales and times in others.
        for id in [34, 35, 52, 53, 55, 56] {
            let kind = NumFmt::Builtin(id).date_kind(45356.0);
            assert_eq!(kind.and_then(|k| serial_date(45356.0, false, k)).as_deref(), Some("2024-03-05"), "{id}");
            assert_eq!(NumFmt::Builtin(id).date_kind(0.75), Some(DateKind::Time), "{id}");
            assert_eq!(NumFmt::Builtin(id).date_kind(45356.75), Some(DateKind::DateTime), "{id}");
        }
    }

    #[test]
    fn elapsed_counts_have_at_least_two_digits() {
        // As the hours do, and as every other time reads (`hh:mm`), whatever the format's layout.
        let elapsed = |code: &str, seconds: f64| NumFmt::code(code).date_kind(1.0).and_then(|k| serial_date(seconds / 86_400.0, false, k));
        assert_eq!(elapsed("[mm]:ss", 90.0).as_deref(), Some("01:30"));
        assert_eq!(elapsed("[m]:ss", 90.0).as_deref(), Some("01:30"));
        assert_eq!(elapsed("[mm]", 60.0).as_deref(), Some("01"));
        assert_eq!(elapsed("[s]", 5.0).as_deref(), Some("05"));
        assert_eq!(elapsed("[s]", 5.5).as_deref(), Some("05.5"));
        assert_eq!(elapsed("[h]:mm:ss", 3_605.0).as_deref(), Some("01:00:05"));
        assert_eq!(elapsed("[h]:mm", 1.5 * 86_400.0).as_deref(), Some("36:00"));
    }

    #[test]
    fn date_cells_read_as_written() {
        let rows = r#"<row r="1"><c r="A1" t="d"><v>06:00</v></c><c r="B1" t="d"><v>2024-03-05T00:00:00</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["06:00", "2024-03-05 00:00"]]);
        // A day the month does not have stays unread instead of rolling over; 1900-02-29 is kept.
        let rows = r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1" t="d"><v>2024-02-31</v></c><c r="C1" t="d"><v>2023-02-29T08:00</v></c><c r="D1" t="d"><v>2024-02-29</v></c><c r="E1" t="d"><v>1900-02-29</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["1", "", "", "2024-02-29", "1900-02-29"]]);
        // A time with an offset keeps its text; a Z reads as the time it marks. A malformed
        // time or offset stays unread.
        let rows = r#"<row r="1"><c r="A1" t="d"><v>2024-03-05T13:45:00+02:00</v></c><c r="B1" t="d"><v>06:00+02:00</v></c><c r="C1" t="d"><v>2024-03-05T13:45:00Z</v></c><c r="D1" t="d"><v>2024-03-05T13:45:00+garbage</v></c><c r="E1" t="d"><v>06:00+2</v></c><c r="F1" t="d"><v>2024-03-05T13:45:00+99:99</v></c><c r="G1" t="d"><v>2024-03-05T13:45:00-0960</v></c><c r="H1" t="d"><v>06:00+24</v></c><c r="I1" t="d"><v>2024-03-05T06:00:00:garbage</v></c><c r="J1" t="d"><v>06:00:00:00</v></c><c r="K1" t="d"><v>2024-03-05T06</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["2024-03-05T13:45:00+02:00", "06:00+02:00", "2024-03-05 13:45"]]);
    }

    #[test]
    fn malformed_date_cell_times_stay_unread() {
        // A compact offset that is not four ASCII digits, a clock field out of range, a `T` with
        // no date, and an offset followed by a Z all stay unread.
        let rows = r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1" t="d"><v>06:00+1€</v></c><c r="C1" t="d"><v>2024-03-05T06:00+1€</v></c><c r="D1" t="d"><v>2024-03-05T06:00:60</v></c><c r="E1" t="d"><v>2024-03-05T06:60</v></c><c r="F1" t="d"><v>2024-03-05T24:00</v></c><c r="G1" t="d"><v>T06:00</v></c><c r="H1" t="d"><v>2024-03-05T13:45:00+02:00Z</v></c><c r="I1" t="d"><v>1800-03-05T06:00:00+02:00Z</v></c><c r="J1" t="d"><v>06:00-05:00Z</v></c><c r="K1" t="d"><v>6:0-05:00</v></c><c r="L1" t="d"><v>6:00</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["1"]]);
        // Valid compact offsets, fractions and times alone are kept.
        let rows = r#"<row r="1"><c r="A1" t="d"><v>2024-03-05T06:00+0200</v></c><c r="B1" t="d"><v>2024-03-05T06:00:59.5</v></c><c r="C1" t="d"><v>06:00</v></c><c r="D1" t="d"><v>06:00-05:00</v></c><c r="E1" t="d"><v>06:00+05:00</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(
            read_rows(&book, Pick::Index(0)).unwrap().1,
            [["2024-03-05T06:00+0200", "2024-03-05 06:00:59.5", "06:00", "06:00-05:00", "06:00+05:00"]]
        );
        assert!(!iso_time_text("06:00+1€"));
        assert!(iso_time_text("06:00+0200"));
    }

    #[test]
    fn hostile_date_cell_text_never_panics() {
        for text in [
            "06:00+1€",
            "06:00-€1",
            "06:00+€€",
            "T",
            "T€",
            "€-€-€T€:€",
            "06:€:00",
            "1€-02-03",
            "2024-0€-03T06:00",
            "Z",
            "+Z",
            "-",
            ":",
            "2024-03-05T06:00+1€Z",
        ] {
            let _ = (iso_time_text(text), iso_date_text(text), iso_time_alone(text), date_part_exists(text), offset_and_z(text));
            let rows = format!(r#"<row r="1"><c r="A1" t="d"><v>{text}</v></c></row>"#);
            let _ = read_rows(&styled_workbook(&rows, "", r#"<xf numFmtId="0"/>"#), Pick::Index(0));
        }
    }

    #[test]
    fn month_names_and_era_years_read_as_dates() {
        assert_eq!(NumFmt::code("mmm hh:mm").date_kind(45356.75), Some(DateKind::DateTime));
        assert_eq!(NumFmt::code(r#"mmm" at "hh:mm"#).date_kind(45356.75), Some(DateKind::DateTime));
        assert_eq!(NumFmt::code(r"mmm\ hh:mm").date_kind(45356.75), Some(DateKind::DateTime));
        assert_eq!(serial_date(45356.75, false, DateKind::DateTime).as_deref(), Some("2024-03-05 18:00"));
        assert_eq!(NumFmt::code("hh:mm").date_kind(0.75), Some(DateKind::Time));
        assert_eq!(NumFmt::code("e/m/d").date_kind(45356.0), Some(DateKind::Date));
        assert_eq!(NumFmt::code("ee mmm").date_kind(45356.0), Some(DateKind::Date));
        assert_eq!(NumFmt::code("0.00E+00").date_kind(45356.0), None);
        assert_eq!(NumFmt::code("General").date_kind(45356.0), None);
    }

    #[test]
    fn the_day_that_never_was_stays_unread_when_its_time_rounds_up() {
        assert_eq!(serial_date(60.9999999999, false, DateKind::DateTime), None);
        assert_eq!(serial_date(60.9999999999, false, DateKind::Date), None);
        assert_eq!(serial_date(61.0, false, DateKind::Date).as_deref(), Some("1900-03-01"));
    }

    #[test]
    fn a_styled_date_cell_keeps_its_time() {
        let rows = r#"<row r="1"><c r="A1" s="1" t="d"><v>2024-03-05T13:45:00</v></c><c r="B1" s="2" t="d"><v>2024-03-05</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="20"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["2024-03-05 13:45", "2024-03-05"]]);
    }

    #[test]
    fn a_date_cell_outside_the_date_system_keeps_its_text() {
        // 1900-02-29 has a serial (60) but no calendar day.
        let rows = r#"<row r="1"><c r="A1" t="d"><v>1899-12-31</v></c><c r="B1" s="1" t="d"><v>1899-12-31T08:30:00</v></c><c r="C1" t="d"><v>1900-02-29</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/><xf numFmtId="14"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["1899-12-31", "1899-12-31T08:30:00", "1900-02-29"]]);
        let rows = r#"<row r="1"><c r="A1" t="d"><v>1903-12-31</v></c><c r="B1" t="d"><v>1904-01-02</v></c></row>"#;
        let book = workbook_with(rows, "", r#"<xf numFmtId="0"/>"#, r#"<workbookPr date1904="1"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["1903-12-31", "1904-01-02"]]);
        // Before 1904, a day the month does not have stays unread; 1900-02-29 is kept, as Excel has it.
        // A trailing Z is read as the converter reads it.
        let rows = r#"<row r="1"><c r="A1" t="d"><v>1900-02-29</v></c><c r="B1" t="d"><v>1896-02-29</v></c><c r="C1" t="d"><v>1896-02-29Z</v></c><c r="D1" t="d"><v>1903-02-29</v></c><c r="E1" t="d"><v>1903-04-31T08:30:00</v></c><c r="F1" t="d"><v>1903-02-29Z</v></c></row>"#;
        let book = workbook_with(rows, "", r#"<xf numFmtId="0"/>"#, r#"<workbookPr date1904="1"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["1900-02-29", "1896-02-29", "1896-02-29Z"]]);
        // Text that is not an ISO date stays unread.
        let rows = r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1" t="d"><v>not-a-date</v></c><c r="C1" t="d"><v>1899-13-01</v></c><c r="D1" t="d"><v>1800-03-05T06:00:00:garbage</v></c><c r="E1" t="d"><v>1800-03-05T06:00:00+garbage</v></c><c r="F1" t="d"><v>1800-03-05T06</v></c><c r="G1" t="d"><v>1800-03-05T1e1:00</v></c><c r="H1" t="d"><v>1800-03-05T06:00:00-garbage</v></c><c r="I1" t="d"><v>1800-03-05T06:00:00-05:00:00</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["1"]]);
        // A date and time before the epoch keeps its text, with seconds, a fraction, an offset or a Z.
        let rows = r#"<row r="1"><c r="A1" t="d"><v>1800-03-05T06:00</v></c><c r="B1" t="d"><v>1800-03-05T06:00:00.5</v></c><c r="C1" t="d"><v>1800-03-05T06:00:00+02:00</v></c><c r="D1" t="d"><v>1800-03-05T06:00:00Z</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(
            read_rows(&book, Pick::Index(0)).unwrap().1,
            [["1800-03-05T06:00", "1800-03-05T06:00:00.5", "1800-03-05T06:00:00+02:00", "1800-03-05T06:00:00Z"]]
        );
        // A date and time with a negative offset keeps its text, before the epoch and after it.
        let rows = r#"<row r="1"><c r="A1" t="d"><v>1800-03-05T06:00:00-05:00</v></c><c r="B1" t="d"><v>2024-03-05T13:45:00-05:00</v></c><c r="C1" t="d"><v>2024-03-05T13:45-0500</v></c><c r="D1" t="d"><v>2024-03-05T13:45:00-05</v></c></row>"#;
        let book = styled_workbook(rows, "", r#"<xf numFmtId="0"/>"#);
        assert_eq!(
            read_rows(&book, Pick::Index(0)).unwrap().1,
            [["1800-03-05T06:00:00-05:00", "2024-03-05T13:45:00-05:00", "2024-03-05T13:45-0500", "2024-03-05T13:45:00-05"]]
        );
    }

    #[test]
    fn large_whole_numbers_keep_their_value() {
        let big = 1_000_000_000_000_000_131_072.0;
        assert_eq!(number(big), "1.0000000000000001E21");
        assert_eq!(number(big).parse::<f64>(), Ok(big));
        assert_eq!(number(1e21), "1E21");
        assert_eq!(number(-1e300), "-1E300");
    }

    #[test]
    fn padding_and_unmatched_conditions_in_sections() {
        assert_eq!(NumFmt::code("mm_;ss").date_kind(0.5), Some(DateKind::Time));
        assert_eq!(NumFmt::code("[>40000]0;[=0]yyyy-mm-dd").date_kind(12.0), None);
        assert_eq!(NumFmt::code("[>40000]0;[=0]yyyy-mm-dd").date_kind(0.0), Some(DateKind::Date));
        assert_eq!(NumFmt::code("[Red] [>=40000]yyyy-mm-dd;0").date_kind(12.0), None);
    }

    #[test]
    fn a_long_format_code_reads_as_general() {
        // A code longer than Excel allows reads as General, so its cells keep their numbers.
        let long = format!("yyyy-mm-dd{}", "0".repeat(MAX_FORMAT_CODE));
        assert_eq!(NumFmt::code(&long).date_kind(45356.0), None);
        let at_limit = format!("yyyy-mm-dd{}", " ".repeat(MAX_FORMAT_CODE - 10));
        assert_eq!(NumFmt::code(&at_limit).date_kind(45356.0), Some(DateKind::Date));
        // Cell formats that name the same code read alike.
        let book = styled_workbook(
            r#"<row r="1"><c r="A1" s="1"><v>45356</v></c><c r="B1" s="2"><v>45356</v></c><c r="C1" s="3"><v>45356</v></c></row>"#,
            &format!(r#"<numFmt numFmtId="164" formatCode="yyyy-mm-dd"/><numFmt numFmtId="165" formatCode="{long}"/>"#),
            r#"<xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="164"/><xf numFmtId="165"/>"#,
        );
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["2024-03-05", "2024-03-05", "45356"]]);
    }

    /// An `.ods` package whose body is `tables` (`table:table` elements).
    fn spreadsheet(tables: &str) -> Result<Vec<u8>, craft_odf::Error> {
        let content = format!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
        );
        let mut w = craft_odf::PackageWriter::new(craft_odf::mime::SPREADSHEET);
        w.file("content.xml", "text/xml", content.as_bytes());
        w.finish()
    }

    #[test]
    fn ods_cells_read_their_typed_values() {
        let book = spreadsheet(
            r#"<table:table table:name="Guests">
              <table:table-row><table:table-cell office:value-type="string"><text:p>Name</text:p></table:table-cell><table:table-cell table:number-columns-repeated="2"/><table:table-cell office:value-type="string"><text:p>When</text:p></table:table-cell><table:table-cell office:value-type="string" table:number-columns-repeated="2"><text:p>Tag</text:p></table:table-cell></table:table-row>
              <table:table-row table:number-rows-repeated="2"><table:table-cell office:value-type="string" table:number-columns-spanned="2"><text:p>Ada<text:s text:c="2"/>L</text:p><text:p>x</text:p><office:annotation><text:p>note</text:p></office:annotation></table:table-cell><table:covered-table-cell office:value-type="string"><text:p>hidden</text:p></table:covered-table-cell><table:table-cell office:value-type="float" office:value="3.50"><text:p>3,5</text:p></table:table-cell><table:table-cell office:value-type="date" office:date-value="2024-03-05T00:00:00"><text:p>05/03/24</text:p></table:table-cell><table:table-cell office:value-type="boolean" office:boolean-value="false"><text:p>NO</text:p></table:table-cell><table:table-cell office:value-type="time" office:time-value="PT13H45M00S"><text:p>01:45 PM</text:p></table:table-cell></table:table-row>
              <table:table-row><table:table-cell office:value-type="date" office:date-value="2024-03-05T13:45:30"><text:p>Tue</text:p></table:table-cell><table:table-cell office:value-type="date" office:date-value="not a date"><text:p>someday</text:p></table:table-cell><table:table-cell office:value-type="percentage" office:value="0.25"><text:p>25%</text:p></table:table-cell><table:table-cell office:value-type="currency" office:value="9"/></table:table-row>
            </table:table>"#,
        )
        .unwrap();
        let (_, rows) = read_rows(&book, Pick::Name("Guests")).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], ["Name", "", "", "When", "Tag", "Tag"]);
        assert_eq!(rows[1], ["Ada  L\nx", "", "3.5", "2024-03-05", "FALSE", "13:45"]);
        assert_eq!(rows[1], rows[2]);
        assert_eq!(rows[3], ["2024-03-05 13:45:30", "someday", "25%", "9"]);
    }

    #[test]
    fn ods_floats_keep_every_digit() {
        let book = spreadsheet(
            r#"<table:table table:name="S"><table:table-row><table:table-cell office:value-type="float" office:value="1.0000000000000002"><text:p>1</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="0.1"><text:p>0.1</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="1000000000000000128"><text:p>1</text:p></table:table-cell></table:table-row></table:table>"#,
        )
        .unwrap();
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["1.0000000000000002", "0.1", "1000000000000000128"]]);
    }

    #[test]
    fn an_ods_date_with_two_zones_reads_its_text() {
        let book = spreadsheet(
            r#"<table:table table:name="Dates">
              <table:table-row><table:table-cell office:value-type="date" office:date-value="2024-03-05T13:45:00+02:00Z"><text:p>offset then Z</text:p></table:table-cell><table:table-cell office:value-type="date" office:date-value="2024-03-05T13:45:00Z+02:00"><text:p>Z then offset</text:p></table:table-cell><table:table-cell office:value-type="date" office:date-value="2024-03-05T13:45:00+02:00"><text:p>one zone</text:p></table:table-cell></table:table-row>
            </table:table>"#,
        )
        .unwrap();
        let (_, rows) = read_rows(&book, Pick::Name("Dates")).unwrap();
        assert_eq!(rows, [["offset then Z", "Z then offset", "2024-03-05 13:45"]]);
    }

    #[test]
    fn ods_dates_and_durations() {
        assert_eq!(iso_time("PT1H59M59.6S").as_deref(), Some("01:59:59.6"));
        assert_eq!(iso_time("PT0.25S").as_deref(), Some("00:00:00.25"));
        assert_eq!(iso_time("PT59M60.50S").as_deref(), Some("01:00:00.5"));
        assert_eq!(iso_time("PT0H0M59S").as_deref(), Some("00:00:59"));
        assert_eq!(iso_time("PT1H2M3S").as_deref(), Some("01:02:03"));
        assert_eq!(iso_time("PT1.S"), None);
        assert_eq!(iso_time("P1000000000000000000D"), None);
    }

    #[test]
    fn a_clock_time_keeps_its_seconds_fraction_as_written() {
        assert_eq!(iso_datetime("2024-03-05T00:00:00.0000000001").as_deref(), Some("2024-03-05 00:00:00.0000000001"));
        assert_eq!(iso_datetime("2024-03-05T13:45:30.1234567891Z").as_deref(), Some("2024-03-05 13:45:30.1234567891"));
        assert_eq!(iso_datetime("2024-03-05T13:45:30.500+02:00").as_deref(), Some("2024-03-05 13:45:30.5"));
        assert_eq!(iso_datetime("2024-03-05T00:00:00.000").as_deref(), Some("2024-03-05"));
        assert_eq!(iso_time("13:45:00.1234567891").as_deref(), Some("13:45:00.1234567891"));
        assert_eq!(iso_time("PT13H45M0.1234567891S").as_deref(), Some("13:45:00.1234567891"));
        assert_eq!(iso_time("13:45:00."), None);
        assert_eq!(iso_time("13:45:00.5x"), None);
        assert_eq!(iso_time("13:45.5"), None);
        assert_eq!(iso_time("23:59:60.5"), None);
        assert_eq!(iso_time("13:   45.5"), None);
        assert_eq!(iso_time("1:45:30.5").as_deref(), Some("01:45:30.5"));
    }

    #[test]
    fn a_typed_ods_value_keeps_to_the_cell_limit() {
        let long = format!("2024-03-05T13:45:30.{}", "1".repeat(MAX_CELL_CHARS));
        let book = spreadsheet(&format!(
            r#"<table:table table:name="Long"><table:table-row><table:table-cell office:value-type="date" office:date-value="{long}"><text:p>x</text:p></table:table-cell></table:table-row></table:table>"#
        ))
        .unwrap();
        let (_, rows) = read_rows(&book, Pick::Name("Long")).unwrap();
        assert_eq!(rows[0][0].chars().count(), MAX_CELL_CHARS);
    }

    #[test]
    fn a_date_alone_drops_its_zone() {
        assert_eq!(iso_datetime("2024-03-05Z").as_deref(), Some("2024-03-05"));
        assert_eq!(iso_datetime("2024-03-05+02:00").as_deref(), Some("2024-03-05"));
        assert_eq!(iso_datetime("2024-03-05-05:00").as_deref(), Some("2024-03-05"));
        assert_eq!(iso_datetime("2024-03-05+02:99"), None);
    }

    #[test]
    fn a_zone_is_at_most_fourteen_hours() {
        assert_eq!(iso_datetime("2024-03-05+14:00").as_deref(), Some("2024-03-05"));
        assert_eq!(iso_datetime("2024-03-05-14:00").as_deref(), Some("2024-03-05"));
        assert_eq!(iso_datetime("2024-03-05+14:01"), None);
        assert_eq!(iso_datetime("2024-03-05-15:00"), None);
        assert_eq!(iso_datetime("2024-03-05T13:45:00+14:00").as_deref(), Some("2024-03-05 13:45"));
        assert_eq!(iso_datetime("2024-03-05T13:45:00+14:01"), None);
        assert_eq!(iso_time("13:45:00-15:00"), None);
    }

    #[test]
    fn a_zone_is_z_or_an_offset_not_both() {
        assert_eq!(iso_datetime("2024-03-05T13:45:00+02:00Z"), None);
        assert_eq!(iso_datetime("2024-03-05T13:45:00Z+02:00"), None);
        assert_eq!(iso_datetime("2024-03-05+02:00Z"), None);
        assert_eq!(iso_datetime("2024-03-05Z+02:00"), None);
        assert_eq!(iso_time("13:45:00+02:00Z"), None);
        assert_eq!(iso_time("13:45:00Z+02:00"), None);
        assert_eq!(iso_datetime("2024-03-05T13:45:00Z").as_deref(), Some("2024-03-05 13:45"));
        assert_eq!(iso_datetime("2024-03-05T13:45:00-05:00").as_deref(), Some("2024-03-05 13:45"));
        assert_eq!(iso_time("13:45:00+02:00").as_deref(), Some("13:45"));
    }

    #[test]
    fn a_zone_offset_has_two_digit_hours_and_minutes() {
        assert_eq!(iso_datetime("2024-03-05T13:45:00+2:00"), None);
        assert_eq!(iso_datetime("2024-03-05T13:45:00+ 2:00"), None);
        assert_eq!(iso_time("13:45:00-5:00"), None);
    }

    #[test]
    fn a_leap_second_is_not_a_time() {
        assert_eq!(iso_datetime("2024-03-05T23:59:60Z"), None);
        assert_eq!(iso_time("23:59:60"), None);
    }

    #[test]
    fn a_duration_with_t_needs_a_time() {
        assert_eq!(iso_time("P1DT"), None);
        assert_eq!(iso_time("P0DT"), None);
        assert_eq!(iso_time("P1D").as_deref(), Some("24:00"));
        assert_eq!(iso_time("PT.S"), None);
        assert_eq!(iso_time("13:45:00Z").as_deref(), Some("13:45"));
        assert_eq!(iso_time("-PT1H").as_deref(), Some("-01:00"));
        assert_eq!(iso_time("P2DT1H30M").as_deref(), Some("49:30"));
        assert_eq!(iso_time("P1D").as_deref(), Some("24:00"));
        assert_eq!(iso_time("P1Y2M"), None);
        assert_eq!(iso_time("PT"), None);
        assert_eq!(iso_time("PT5"), None);
        assert_eq!(iso_time("PT1H2H"), None);
        assert_eq!(iso_time("PT1S2H"), None);
        assert_eq!(iso_datetime("2024-03-05T"), None);
        assert_eq!(iso_datetime("2024-03-05T00:00:00.500").as_deref(), Some("2024-03-05 00:00:00.5"));
        assert_eq!(iso_time("00:00:00.250").as_deref(), Some("00:00:00.25"));
        assert_eq!(iso_time("25:00"), None);
        assert_eq!(iso_datetime("2024-03-05T00:00:00.000").as_deref(), Some("2024-03-05"));
        assert_eq!(iso_datetime("2024-03-05T13:45:30+02:00").as_deref(), Some("2024-03-05 13:45:30"));
        assert_eq!(iso_datetime("2024-13-05"), None);
        assert_eq!(iso_datetime("2023-02-29"), None);
        assert_eq!(iso_datetime("2024-03-05junk"), None);
        assert_eq!(iso_datetime("2024-03-05T13:99"), None);
    }
}
