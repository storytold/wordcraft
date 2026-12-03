//! Spreadsheets as mail-merge recipient lists via `craft-ods`, `craft-xls`, and `craft-xlsx`.

use std::collections::{BTreeMap, HashMap, HashSet};

use craft_sheet::{CellRef, Value};

pub const EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xls", "ods"];
pub const MAX_ROWS: usize = 100_000;
pub const MAX_COLS: usize = 1_000;
pub const MAX_CELL_CHARS: usize = 32_767;
/// Most cells kept in all (blank cells between values count).
pub const MAX_CELLS: usize = 2_000_000;
/// Most bytes of cell text kept from one sheet: a shared string (or a repeated cell) is stored
/// once in the file but copied into every cell that uses it, so a small file could otherwise
/// ask for many gigabytes. Cells past the budget are ignored.
pub const MAX_TEXT_BYTES: usize = 64 << 20;
/// Most bytes of cell text made from one sheet, cells written again included: a sheet can write
/// one cell many times, and only its last text is kept.
pub const MAX_TEXT_MADE: usize = 2 * MAX_TEXT_BYTES;
/// Largest zip entry inflated.
pub const MAX_ENTRY: u64 = 64 << 20;
/// Most bytes inflated from one workbook.
pub const MAX_TOTAL: u64 = 160 << 20;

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
        if let Ok(mut pkg) = craft_xlsx::Package::open(bytes, &xlsx_limits())
            && pkg.workbook().is_ok()
        {
            return Some(Kind::Xlsx);
        }
        // The mimetype entry alone, without parsing the cells.
        if craft_ods::is_ods(bytes) {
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
    if let Ok(mut pkg) = craft_xlsx::Package::open(bytes, &xlsx_limits())
        && let Ok(wb) = pkg.workbook()
    {
        return Ok(wb.sheets.into_iter().map(|s| s.name).collect());
    }
    if let Ok(book) = craft_ods::read(bytes, &ods_options(Some(usize::MAX))) {
        return Ok(book.sheets.into_iter().map(|s| s.name).collect());
    }
    Err("not an Excel or OpenDocument spreadsheet".into())
}

/// The package and XML limits for an `.xlsx`: the parts a recipient list reads, inflated up to
/// [`MAX_ENTRY`] each and [`MAX_TOTAL`] in all.
fn xlsx_limits() -> craft_xlsx::Limits {
    let mut limits = craft_xlsx::Limits::default();
    limits.package.max_entries = crate::MAX_ZIP_ENTRIES as usize;
    limits.package.max_part = MAX_ENTRY;
    limits.package.max_total = MAX_TOTAL;
    limits.package.max_work = MAX_TOTAL;
    limits.xml.max_input = MAX_ENTRY as usize;
    limits
}

/// The package, cell and text limits for an `.ods`, keeping the cells of `only_sheet` alone
/// (`Some(usize::MAX)`: none, for the sheet names). Cells past [`MAX_TEXT_BYTES`] of text are
/// left out instead of refusing the file; a sheet with more than [`MAX_CELLS`] cells is refused.
fn ods_options(only_sheet: Option<usize>) -> craft_ods::Options {
    craft_ods::Options {
        package: craft_odf::Limits { max_entries: crate::MAX_ZIP_ENTRIES, max_entry: MAX_ENTRY, max_total: MAX_TOTAL },
        max_cells: MAX_CELLS as u64,
        max_text: MAX_TEXT_BYTES as u64,
        truncate_text: true,
        only_sheet,
        ..craft_ods::Options::default()
    }
}

/// Leaves out the last row of `sheet`, read from `bytes` with [`ods_options`] and cut short at
/// [`MAX_TEXT_BYTES`], when the text ran out inside it, so that no recipient is left with only
/// some of its fields. A second read with room for one more cell (its text and its value
/// attribute, each within `max_cell_text`) tells: it keeps more of that row only if the first
/// read cut the row short. The second read may keep one more cell for each byte of that room,
/// so its cell and merge limits get the same room. When the second read still fails (the cells
/// after the cut are malformed, or keep no text), the row is left out.
fn drop_cut_ods_row(bytes: &[u8], i: usize, sheet: &mut craft_ods::Sheet) {
    let Some(last) = sheet.cells.keys().map(|r| r.row).max() else { return };
    let in_last = |s: &craft_ods::Sheet| s.cells.keys().filter(|r| r.row == last).count();
    let mut options = ods_options(Some(i));
    let room = 2 * options.max_cell_text as u64 + 1;
    options.max_text = options.max_text.saturating_add(room);
    options.max_cells = options.max_cells.saturating_add(room);
    options.max_merges = options.max_merges.saturating_add(room);
    let further = craft_ods::read(bytes, &options).ok();
    let cut = further.as_ref().and_then(|b| b.sheets.get(i)).is_none_or(|s| in_last(s) > in_last(sheet));
    if cut {
        sheet.cells.retain(|r, _| r.row != last);
    }
}

pub fn read_rows(bytes: &[u8], pick: Pick<'_>) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    if craft_xls::is_xls(bytes) {
        let read = craft_xls::read(bytes).map_err(|e| e.to_string())?;
        let names: Vec<String> = read.workbook.sheets.iter().map(|s| s.name.clone()).collect();
        let i = resolve(&names, pick)?;
        let sheet = &read.workbook.sheets[i];
        return Ok((names, cells_to_rows(&sheet.cells, |c| format_value(&c.value))));
    }
    if let Ok(mut pkg) = craft_xlsx::Package::open(bytes, &xlsx_limits())
        && let Ok(wb) = pkg.workbook()
    {
        let names: Vec<String> = wb.sheets.iter().map(|s| s.name.clone()).collect();
        let i = resolve(&names, pick)?;
        let strings = pkg.shared_strings().map_err(|e| e.to_string())?;
        let mut grid = Grid::default();
        pkg.sheet(&wb.sheets[i], |row| {
            for cell in &row.cells {
                grid.insert(cell.at.row, cell.at.col, || format_value(&cell.value.resolve(&strings, wb.date_1904)));
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        return Ok((names, grid.into_rows()));
    }
    if let Ok(listed) = craft_ods::read(bytes, &ods_options(Some(usize::MAX))) {
        let names: Vec<String> = listed.sheets.into_iter().map(|s| s.name).collect();
        let i = resolve(&names, pick)?;
        let mut book = craft_ods::read(bytes, &ods_options(Some(i))).map_err(|e| e.to_string())?;
        let truncated = book.text_truncated;
        let sheet = book.sheets.get_mut(i).ok_or("no such sheet")?;
        if truncated {
            drop_cut_ods_row(bytes, i, sheet);
            log::warn!("sheet: cells past {MAX_TEXT_BYTES} bytes of text are left out of the recipient list");
        }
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

fn format_value(v: &Value) -> String {
    match v {
        Value::Empty => String::new(),
        Value::Text(s) => s.chars().take(MAX_CELL_CHARS).collect(),
        Value::Number(n) => {
            if n.is_finite() {
                if (*n - n.trunc()).abs() == 0.0 && n.abs() < 1e15 { format!("{:.0}", n) } else { format!("{n}") }
            } else {
                String::new()
            }
        }
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Error(e) => e.to_string(),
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
        (Some(T::Float | T::Boolean), Some(_)) => c.value().map(|v| format_value(&v)),
        (Some(T::Date), Some(v)) => iso_datetime(v),
        (Some(T::Time), Some(v)) => iso_time(v),
        (Some(T::Percentage | T::Currency | T::String), Some(_)) if c.text.is_empty() => c.value().map(|v| format_value(&v)),
        _ => None,
    };
    typed.map(|s| s.chars().take(MAX_CELL_CHARS).collect()).unwrap_or_else(|| c.text.chars().take(MAX_CELL_CHARS).collect())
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
    let mut grid = Grid::default();
    for (r, c) in cells {
        grid.insert(r.row, r.col, || fmt(c));
    }
    grid.into_rows()
}

/// Cells kept under the caps: cells past [`MAX_ROWS`] or [`MAX_COLS`] are ignored, and once a cell
/// would take the cells kept past [`MAX_CELLS`] (blank cells before a value in its row count), their
/// text past [`MAX_TEXT_BYTES`], or the text made past [`MAX_TEXT_MADE`], its row and every cell
/// after it are ignored, and so is a kept row that a cell after it is written to.
#[derive(Default)]
struct Grid {
    rows: BTreeMap<u32, BTreeMap<u32, String>>,
    /// Cells the rows hold, blank ones included: each row is as wide as its last value.
    cells: usize,
    text: usize,
    /// Bytes of text made for cells, including text a later write of the same cell replaced.
    made: usize,
    full: bool,
}

impl Grid {
    /// Keep the text `value` makes at `row`, `col` if it fits. `value` is not called for a cell
    /// that is ignored for its position or after the grid is full.
    fn insert(&mut self, row: u32, col: u32, value: impl FnOnce() -> String) {
        if row as usize >= MAX_ROWS || col as usize >= MAX_COLS {
            return;
        }
        if self.full {
            // A row kept before the grid filled up and written again now (row numbers that
            // repeat) would keep only some of its cells.
            self.rows.remove(&row);
            return;
        }
        let s = value();
        self.made = self.made.saturating_add(s.len());
        if self.made > MAX_TEXT_MADE {
            self.fill(row);
            return;
        }
        if s.is_empty() {
            // A cell written again as empty is empty.
            if let Some(cols) = self.rows.get_mut(&row) {
                let width = |cols: &BTreeMap<u32, String>| cols.keys().next_back().map_or(0, |&c| c as usize + 1);
                let before = width(cols);
                if let Some(old) = cols.remove(&col) {
                    self.text = self.text.saturating_sub(old.len());
                    // The row is as wide as its last value now.
                    self.cells = self.cells.saturating_sub(before - width(cols));
                }
            }
            return;
        }
        let cols = self.rows.get(&row);
        let width = cols.and_then(|cols| cols.keys().next_back()).map_or(0, |&c| c as usize + 1);
        // A cell written twice keeps its last text.
        let replaced = cols.and_then(|cols| cols.get(&col)).map_or(0, String::len);
        let cells = self.cells.saturating_add((col as usize + 1).saturating_sub(width));
        let text = self.text.saturating_sub(replaced).saturating_add(s.len());
        if cells > MAX_CELLS || text > MAX_TEXT_BYTES {
            self.fill(row);
            return;
        }
        self.cells = cells;
        self.text = text;
        self.rows.entry(row).or_default().insert(col, s);
    }

    /// Ignore every cell from now on, and the cells kept so far in `row`, so that no recipient is
    /// left with only some of its fields.
    fn fill(&mut self, row: u32) {
        self.full = true;
        self.rows.remove(&row);
        log::warn!(
            "sheet: cells past {MAX_CELLS} cells, {MAX_TEXT_BYTES} bytes of text or {MAX_TEXT_MADE} bytes of text made are left out of the recipient list"
        );
    }

    /// The rows with a value, each as wide as its last value.
    fn into_rows(self) -> Vec<Vec<String>> {
        self.rows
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One long shared string in thousands of cells stays under the text budget.
    #[test]
    fn a_shared_string_in_many_cells_stays_under_the_text_budget() {
        let long = "x".repeat(MAX_CELL_CHARS);
        let rows: String = (1..=3_000).map(|r| format!(r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#)).collect();
        let book = craft_xlsx::testing::workbook(&[("S", &rows)], &[&long]).unwrap();
        assert_eq!(detect(&book), Some(Kind::Xlsx));
        let (_, rows) = read_rows(&book, Pick::Index(0)).unwrap();
        let total: usize = rows.iter().flatten().map(String::len).sum();
        assert!(total <= MAX_TEXT_BYTES, "{total} bytes of cell text");
        assert!(rows.len() > 1_000, "the budget still keeps a real list: {}", rows.len());
    }

    /// Blank cells before a value far to the right count against the cell budget.
    #[test]
    fn values_far_right_stay_under_the_cell_budget() {
        // Column ALL is the 1,000th column.
        let rows: String = (1..=2_100).map(|r| format!(r#"<row r="{r}"><c r="ALL{r}"><v>1</v></c></row>"#)).collect();
        let book = craft_xlsx::testing::workbook(&[("S", &rows)], &[]).unwrap();
        let (_, rows) = read_rows(&book, Pick::Index(0)).unwrap();
        assert!(rows.iter().all(|r| r.len() == MAX_COLS && r[MAX_COLS - 1] == "1"));
        let cells: usize = rows.iter().map(Vec::len).sum();
        assert!(cells <= MAX_CELLS, "{cells} cells");
        assert_eq!(rows.len(), MAX_CELLS / MAX_COLS);
    }

    /// A cell written twice is charged for its last text only.
    #[test]
    fn a_rewritten_cell_is_charged_once() {
        let mut grid = Grid::default();
        grid.insert(0, 0, || "x".repeat(MAX_TEXT_BYTES - 1));
        grid.insert(0, 0, || "short".to_string());
        grid.insert(1, 0, || "next".to_string());
        assert!(!grid.full);
        assert_eq!(grid.into_rows(), [["short"], ["next"]]);
    }

    /// A row kept before the grid filled up, written again after it (a sheet whose row numbers
    /// repeat), is left out, so that no recipient is left with only some of its fields. A write
    /// ignored for its position leaves it.
    #[test]
    fn a_kept_row_written_after_the_grid_is_full_is_left_out() {
        let mut grid = Grid::default();
        grid.insert(0, 0, || "A1".to_string());
        grid.insert(1, 0, || "A2".to_string());
        while !grid.full {
            grid.insert(0, 1, || "x".repeat(MAX_TEXT_BYTES - 10));
        }
        grid.insert(1, MAX_COLS as u32, || "z".to_string());
        assert_eq!(grid.rows.keys().copied().collect::<Vec<_>>(), [1]);
        grid.insert(1, 1, || "B2".to_string());
        assert!(grid.into_rows().is_empty());
    }

    /// A cell written again as empty is empty, and its text no longer counts.
    #[test]
    fn a_cell_rewritten_as_empty_is_released() {
        let mut grid = Grid::default();
        grid.insert(0, 0, || "x".repeat(MAX_TEXT_BYTES - 1));
        grid.insert(0, 0, String::new);
        grid.insert(1, 0, || "y".repeat(MAX_TEXT_BYTES - 1));
        assert!(!grid.full);
        assert_eq!(grid.into_rows().len(), 1);
        // Clearing a row's last value gives back the blank cells before it.
        let mut grid = Grid::default();
        for row in 0..2_000 {
            grid.insert(row, 999, || "1".to_string());
            grid.insert(row, 999, String::new);
        }
        grid.insert(2_000, 999, || "1".to_string());
        assert!(!grid.full);
        assert_eq!(grid.cells, 1_000);
    }

    /// Text made for a cell written again still counts, so rewriting one cell cannot copy text
    /// without end.
    #[test]
    fn rewrites_of_one_cell_stay_under_the_made_text_budget() {
        let long = "x".repeat(MAX_CELL_CHARS);
        let mut grid = Grid::default();
        let mut made = 0usize;
        for _ in 0..10_000 {
            grid.insert(0, 0, || {
                made += long.len();
                long.clone()
            });
        }
        assert!(grid.full);
        assert!(made <= MAX_TEXT_MADE + MAX_CELL_CHARS, "{made} bytes made");
        // The same through a sheet that repeats one row holding one long shared string.
        let rows: String = (0..5_000).map(|_| r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>"#).collect();
        let book = craft_xlsx::testing::workbook(&[("S", &rows)], &[&long]).unwrap();
        let (_, rows) = read_rows(&book, Pick::Index(0)).unwrap();
        assert!(rows.is_empty(), "{} rows", rows.len());
    }

    /// The row in which the grid fills is left out whole.
    #[test]
    fn the_row_that_fills_the_grid_is_left_out() {
        let mut grid = Grid::default();
        grid.insert(0, 0, || "a".to_string());
        grid.insert(1, 0, || "b".to_string());
        grid.insert(1, 1, || "x".repeat(MAX_TEXT_BYTES));
        grid.insert(2, 0, || "c".to_string());
        assert!(grid.full);
        assert_eq!(grid.into_rows(), [["a"]]);
    }

    #[test]
    fn ods_names_and_one_sheet_read() {
        let book = craft_ods::testing::spreadsheet(
            r#"<table:table table:name="First"><table:table-row><table:table-cell office:value-type="string"><text:p>a</text:p></table:table-cell></table:table-row></table:table><table:table table:name="Guests"><table:table-row><table:table-cell office:value-type="string"><text:p>Name</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell office:value-type="string"><text:p>Ada</text:p></table:table-cell></table:table-row></table:table>"#,
        )
        .unwrap();
        assert_eq!(detect(&book), Some(Kind::Ods));
        assert_eq!(sheet_names(&book).unwrap(), ["First", "Guests"]);
        assert_eq!(
            read_rows(&book, Pick::Name("guests")).unwrap(),
            (vec!["First".to_string(), "Guests".to_string()], vec![vec!["Name".to_string()], vec!["Ada".to_string()]])
        );
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["a"]]);
        assert!(read_rows(&book, Pick::Index(2)).is_err());
    }

    /// A long OpenDocument cell keeps its first [`MAX_CELL_CHARS`] characters.
    #[test]
    fn a_long_ods_cell_keeps_the_cell_limit() {
        let long = "é".repeat(MAX_CELL_CHARS + 5);
        let book = craft_ods::testing::spreadsheet(&format!(
            r#"<table:table table:name="S"><table:table-row><table:table-cell office:value-type="string"><text:p>{long}</text:p></table:table-cell></table:table-row></table:table>"#
        ))
        .unwrap();
        let rows = read_rows(&book, Pick::Index(0)).unwrap().1;
        assert_eq!(rows, [["é".repeat(MAX_CELL_CHARS)]]);
    }

    /// An OpenDocument sheet that passes [`MAX_TEXT_BYTES`] of text keeps the complete rows
    /// before that point and leaves out the rest, the row cut short included.
    #[test]
    fn an_ods_sheet_past_the_text_budget_keeps_its_complete_rows() {
        let cell = |t: &str| format!(r#"<table:table-cell office:value-type="string"><text:p>{t}</text:p></table:table-cell>"#);
        let sheet = |rows: String| {
            craft_ods::testing::spreadsheet(&format!(
                r#"<table:table table:name="S"><table:table-row>{}{}</table:table-row>{rows}</table:table>"#,
                cell("Name"),
                cell("Note")
            ))
            .unwrap()
        };
        // 2,000 bytes a row: 33,554 copies fit after the header, with 856 bytes to spare.
        for (a, b, why) in [(100, 1_900, "the text runs out inside a row"), (1_000, 1_000, "the text runs out between rows")] {
            let (a, b) = ("a".repeat(a), "b".repeat(b));
            let book = sheet(format!(r#"<table:table-row table:number-rows-repeated="40000">{}{}</table:table-row>"#, cell(&a), cell(&b)));
            let rows = read_rows(&book, Pick::Index(0)).unwrap().1;
            assert_eq!(rows[0], ["Name", "Note"], "{why}");
            assert_eq!(rows.len(), 1 + 33_554, "{why}");
            assert!(rows[1..].iter().all(|r| r[..] == [a.as_str(), b.as_str()]), "{why}: a row has only some of its fields");
        }
        // A row of 856 bytes first: the last copy ends exactly at the budget and is kept.
        let (a, b, fill) = ("a".repeat(1_000), "b".repeat(1_000), "c".repeat(856));
        let book = sheet(format!(
            r#"<table:table-row>{}</table:table-row><table:table-row table:number-rows-repeated="40000">{}{}</table:table-row>"#,
            cell(&fill),
            cell(&a),
            cell(&b)
        ));
        let rows = read_rows(&book, Pick::Index(0)).unwrap().1;
        assert_eq!(rows[..2], [vec!["Name".to_string(), "Note".to_string()], vec![fill]]);
        assert_eq!(rows.len(), 2 + 33_554, "the row that ends at the budget is kept");
        assert!(rows[2..].iter().all(|r| r[..] == [a.as_str(), b.as_str()]), "a row has only some of its fields");
        // One row whose repeated cells pass the budget on their own.
        let long = "x".repeat(1_000_000);
        let book = sheet(format!(
            r#"<table:table-row><table:table-cell table:number-columns-repeated="100" office:value-type="string"><text:p>{long}</text:p></table:table-cell></table:table-row>"#
        ));
        assert_eq!(read_rows(&book, Pick::Index(0)).unwrap().1, [["Name", "Note"]]);
    }

    /// An OpenDocument sheet whose text runs out between rows close to [`MAX_CELLS`] cells keeps
    /// its last complete row.
    #[test]
    fn an_ods_sheet_past_the_text_budget_near_the_cell_budget_keeps_its_last_row() {
        // 33,723 bytes in 1,000 cells a row: 1,990 copies fit, with 94 bytes to spare, fewer than
        // the first cell of the next copy needs.
        let (first, rest) = ("a".repeat(1_755), "b".repeat(32));
        let book = craft_ods::testing::spreadsheet(&format!(
            r#"<table:table table:name="S"><table:table-row table:number-rows-repeated="3000"><table:table-cell office:value-type="string"><text:p>{first}</text:p></table:table-cell><table:table-cell table:number-columns-repeated="999" office:value-type="string"><text:p>{rest}</text:p></table:table-cell></table:table-row></table:table>"#
        ))
        .unwrap();
        let rows = read_rows(&book, Pick::Index(0)).unwrap().1;
        assert_eq!(rows.len(), 1_990);
        assert!(rows.iter().all(|r| r.len() == 1_000 && r[0] == first && r[1..].iter().all(|c| *c == rest)));
    }

    /// An OpenDocument sheet with more than a million cells, and fewer than [`MAX_CELLS`], is read
    /// whole.
    #[test]
    fn an_ods_sheet_under_the_cell_budget_is_read_whole() {
        let book = craft_ods::testing::spreadsheet(
            r#"<table:table table:name="S"><table:table-row table:number-rows-repeated="75000"><table:table-cell table:number-columns-repeated="20" office:value-type="float" office:value="1"><text:p>1</text:p></table:table-cell></table:table-row></table:table>"#,
        )
        .unwrap();
        let rows = read_rows(&book, Pick::Index(0)).unwrap().1;
        assert_eq!(rows.len(), 75_000);
        assert!(rows.iter().all(|r| r.len() == 20 && r.iter().all(|c| c == "1")));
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
