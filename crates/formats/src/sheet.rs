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
        return Ok((names, cells_to_rows(&sheet.cells, |c| format_value(&c.value))));
    }
    if let Ok(mut pkg) = craft_xlsx::Package::open(bytes, &craft_xlsx::Limits::default())
        && let Ok(wb) = pkg.workbook()
    {
        let names: Vec<String> = wb.sheets.iter().map(|s| s.name.clone()).collect();
        let i = resolve(&names, pick)?;
        check_complete(bytes, &mut pkg, &wb.sheets[i])?;
        let strings = pkg.shared_strings().map_err(|e| e.to_string())?;
        let mut grid: BTreeMap<(u32, u32), String> = BTreeMap::new();
        let mut text_missing = false;
        pkg.sheet(&wb.sheets[i], |row| {
            if (row.index as usize) < MAX_ROWS {
                for cell in &row.cells {
                    if (cell.at.col as usize) < MAX_COLS {
                        text_missing |= matches!(cell.value, craft_xlsx::CellValue::Shared(n) if n as usize >= strings.len());
                        let s = format_value(&cell.value.resolve(&strings, wb.date_1904));
                        if !s.is_empty() {
                            grid.insert((cell.at.row, cell.at.col), s);
                        }
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        if text_missing {
            return Err(incomplete(&wb.sheets[i].name, "the text of some cells is missing from the file"));
        }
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

/// Refuses the workbook `bytes`, open as `pkg`, when the XML of `sheet` or of the shared strings is
/// malformed or cut short. [`craft_xlsx::Package`] reads such a part as far as it can, and the
/// recipients after the damage would be left out of the merge without a word (#3768).
fn check_complete(bytes: &[u8], pkg: &mut craft_xlsx::Package<'_>, sheet: &craft_xlsx::SheetEntry) -> Result<(), String> {
    if pkg.is_binary() {
        return Ok(());
    }
    let rels = pkg.workbook_rels().map_err(|e| e.to_string())?;
    let strings = rels.first("sharedStrings").filter(|r| !r.external).map_or("xl/sharedStrings.xml", |r| r.target.as_str());
    let mut options = pkg.xml_options();
    options.strict_end_tags = true;
    // Opened again: a part read twice from one package counts twice toward its size limit.
    let mut parts = craft_xlsx::Package::open(bytes, &craft_xlsx::Limits::default()).map_err(|e| e.to_string())?;
    let mut bad_index = false;
    for part in sheet.part.as_deref().into_iter().chain([strings]) {
        // Missing shared strings lose a recipient only when a cell refers to them, which `read_rows` refuses.
        let Some(xml) = parts.opc().read(part).map_err(|e| e.to_string())? else { continue };
        options
            .parse_streaming(&xml, &["row", "si"], |el| {
                bad_index |= el.children("c").any(|c| {
                    c.attr("t") == Some("s") && c.child("v").is_some_and(|v| !v.text().trim().is_empty() && v.text().trim().parse::<u32>().is_err())
                });
                Ok::<(), craft_xlsx::Error>(())
            })
            .map_err(|e| incomplete(&sheet.name, &e.to_string()))?;
    }
    // `craft_xlsx` reads such an index as a value that is no text, and the cell as empty.
    if bad_index {
        return Err(incomplete(&sheet.name, "a cell refers to a shared string by a number that is not an index"));
    }
    Ok(())
}

/// The error for a sheet some of whose recipients can't be read, and `why`.
fn incomplete(sheet: &str, why: &str) -> String {
    format!(
        "the sheet \"{sheet}\" can't be read in full ({why}), so recipients would be missing; open the workbook in a spreadsheet program, save it and select it again"
    )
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
    typed.map(clamp_cell).unwrap_or_else(|| clamp_cell(c.text.clone()))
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

    /// An `.xlsx` workbook with one sheet, "Guests", of the parts `sheet` and `strings` (left
    /// out of the package when empty).
    fn workbook(sheet: &str, strings: &str) -> Vec<u8> {
        const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
        const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        const TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";
        let parts = [
            (
                "[Content_Types].xml",
                format!(
                    r#"<Types xmlns="{PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="{TYPE}.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="{TYPE}.worksheet+xml"/><Override PartName="/xl/sharedStrings.xml" ContentType="{TYPE}.sharedStrings+xml"/></Types>"#
                ),
            ),
            (
                "_rels/.rels",
                format!(
                    r#"<Relationships xmlns="{PACKAGE}/relationships"><Relationship Id="rId1" Type="{OFFICE}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/workbook.xml",
                format!(r#"<workbook xmlns="{MAIN}" xmlns:r="{OFFICE}"><sheets><sheet name="Guests" sheetId="1" r:id="rId1"/></sheets></workbook>"#),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                format!(
                    r#"<Relationships xmlns="{PACKAGE}/relationships"><Relationship Id="rId1" Type="{OFFICE}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{OFFICE}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
                ),
            ),
            ("xl/worksheets/sheet1.xml", format!(r#"<worksheet xmlns="{MAIN}">{sheet}"#)),
            ("xl/sharedStrings.xml", format!(r#"<sst xmlns="{MAIN}">{strings}"#)),
        ];
        let mut z = craft_zip::Writer::new();
        for (name, xml) in parts.iter().filter(|(name, _)| *name != "xl/sharedStrings.xml" || !strings.is_empty()) {
            z.add(name, xml.as_bytes(), craft_zip::Compression::Deflated).unwrap();
        }
        z.finish().unwrap()
    }

    /// #3768: a list that can only be read in part is refused, not loaded without the rest.
    #[test]
    fn a_damaged_spreadsheet_is_refused_not_read_in_part() {
        let rows = r#"<sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="A2" t="s"><v>1</v></c></row><row r="3"><c r="A3" t="s"><v>2</v></c></row>"#;
        let strings = "<si><t>Name</t></si><si><t>Ada</t></si><si><t>Alan</t></si>";
        let (sheet_end, strings_end) = ("</sheetData></worksheet>", "</sst>");
        let read = |sheet: &str, strings: &str| read_rows(&workbook(sheet, strings), Pick::Index(0)).map(|(_, rows)| rows);

        let whole = read(&format!("{rows}{sheet_end}"), &format!("{strings}{strings_end}"));
        assert_eq!(whole.unwrap(), [["Name"], ["Ada"], ["Alan"]]);
        let refused = |sheet: &str, strings: &str| {
            let e = read(sheet, strings).unwrap_err();
            assert!(e.contains("Guests") && e.contains("can't be read in full"), "{e}");
        };
        // The sheet stops inside its last row, or has a broken tag there.
        refused(rows.strip_suffix("</v></c></row>").unwrap(), &format!("{strings}{strings_end}"));
        refused(&format!("{}{sheet_end}", rows.replace("<v>2</v>", "<v>2</c>")), &format!("{strings}{strings_end}"));
        // The shared strings stop inside the last name.
        refused(&format!("{rows}{sheet_end}"), strings.strip_suffix("an</t></si>").unwrap());
        // A cell refers to a shared string by a number that is not an index.
        for index in ["-1", "4294967296", "x"] {
            refused(&format!("{}{sheet_end}", rows.replace("<v>2</v>", &format!("<v>{index}</v>"))), &format!("{strings}{strings_end}"));
        }
        // The shared strings are not in the file.
        refused(&format!("{rows}{sheet_end}"), "");
        // The shared strings are whole but hold fewer names than the sheet refers to.
        refused(&format!("{rows}{sheet_end}"), &format!("<si><t>Name</t></si>{strings_end}"));

        let ods =
            spreadsheet(r#"<table:table table:name="Guests"><table:table-row><table:table-cell office:value-type="string"><text:p>Ada</text:p>"#);
        assert!(read_rows(&ods.unwrap(), Pick::Index(0)).is_err());
    }

    /// Nothing is lost from a sheet of numbers when the shared strings its workbook names are missing.
    #[test]
    fn a_sheet_of_numbers_loads_without_its_shared_strings() {
        let sheet = r#"<sheetData><row r="1"><c r="A1"><v>7</v></c></row><row r="2"><c r="A2"><v>8</v></c></row></sheetData></worksheet>"#;
        let (_, rows) = read_rows(&workbook(sheet, ""), Pick::Index(0)).unwrap();
        assert_eq!(rows, [["7"], ["8"]]);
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
