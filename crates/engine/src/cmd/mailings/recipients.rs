use super::filter::refresh_shown;
use super::{CmdError, CmdResult, Session, Value, json, p};
use wordcraft_formats::sheet::Cell;

/// The field separator: whichever of `,` `;` and tab the first non-blank record (outside quotes) uses most.
fn csv_separator(text: &str) -> char {
    let mut quoted = false;
    let mut unquoted = String::new();
    // A quoted header may span physical lines; infer from the first complete record.
    for c in text.split_inclusive(['\n', '\r']).skip_while(|line| line.trim().is_empty()).flat_map(str::chars) {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted {
            if c == '\n' || c == '\r' {
                break;
            }
            unquoted.push(c);
        }
    }
    [',', ';', '\t'].into_iter().max_by_key(|c| unquoted.matches(*c).count()).unwrap_or(',')
}

/// What a CSV may hold while it is read: the parser refuses a list that is over these, so a
/// hostile file is never built and then cut.
#[derive(Clone, Copy)]
pub struct CsvLimits {
    /// Most columns in a record.
    pub fields: usize,
    /// Most cells in the list: its records times its widest record.
    pub cells: usize,
    /// Most bytes of cell text in all.
    pub text: usize,
}

/// Parse CSV (RFC 4180-ish: quotes, doubled quotes, commas/semicolons/tabs).
///
/// The limits are kept while the list is read, not after it: a record wider than
/// `limits.fields`, a list of more than `limits.cells` cells, or more than `limits.text` bytes
/// of cell text is refused, rather than built and then cut.
pub fn parse_csv(text: &str, limits: &CsvLimits) -> Result<Vec<Vec<String>>, CmdError> {
    let sep = csv_separator(text);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut q = false;
    // The widest record read so far, and the bytes of cell text read so far.
    let mut widest = 0usize;
    let mut text_bytes = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if q {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cell.push('"');
                    chars.next();
                } else {
                    q = false;
                }
            } else {
                cell.push(c);
            }
        } else if c == '"' {
            q = true;
        } else if c == sep {
            end_cell(&mut row, &mut cell, &mut text_bytes, limits)?;
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            end_cell(&mut row, &mut cell, &mut text_bytes, limits)?;
            end_row(&mut rows, &mut row, &mut widest, limits)?;
        } else {
            cell.push(c);
        }
        // The text read so far: the finished cells and the one being read.
        if text_bytes.saturating_add(cell.len()) > limits.text {
            return Err(CmdError::Failed(format!("the CSV can't have more than {} of text", text_size(limits.text))));
        }
        if rows.len() > 100_000 {
            break;
        }
    }
    // The last cell, when the file doesn't end with a line break.
    end_cell(&mut row, &mut cell, &mut text_bytes, limits)?;
    end_row(&mut rows, &mut row, &mut widest, limits)?;
    Ok(rows)
}

/// A finished cell joins the record: the record's width stays inside the limit.
fn end_cell(row: &mut Vec<String>, cell: &mut String, text_bytes: &mut usize, limits: &CsvLimits) -> Result<(), CmdError> {
    *text_bytes = text_bytes.saturating_add(cell.len());
    row.push(std::mem::take(cell));
    if row.len() > limits.fields {
        return Err(CmdError::Failed(format!("the CSV can't have more than {} columns", limits.fields)));
    }
    Ok(())
}

/// A finished record joins the list (an empty one is dropped). The list costs its records times
/// its widest record — a recipient list pads every record to the header's width — so a list
/// over the limit is refused here, while it is read.
fn end_row(rows: &mut Vec<Vec<String>>, row: &mut Vec<String>, widest: &mut usize, limits: &CsvLimits) -> Result<(), CmdError> {
    if row.iter().any(|x| !x.is_empty()) {
        *widest = (*widest).max(row.len());
        rows.push(std::mem::take(row));
    } else {
        row.clear();
    }
    if rows.len().saturating_mul(*widest) > limits.cells {
        return Err(CmdError::Failed(format!("the CSV can't have more than {} cells (its records times its widest record)", limits.cells)));
    }
    Ok(())
}

/// A byte budget, said the way a reader says it.
fn text_size(bytes: usize) -> String {
    if bytes >= 1 << 20 { format!("{} MB", bytes >> 20) } else { format!("{bytes} bytes") }
}

/// Most records and fields a recipient list keeps.
const MAX_RECORDS: usize = 100_000;

pub const MAX_FIELDS: usize = 1_000;

/// Most cells a recipient list keeps: its records times its fields. A recipient list pads every
/// record to the header's width, so this is what a list costs, not how many values it says.
pub const MAX_CELLS: usize = 2_000_000;

/// Most bytes of cell text a recipient list keeps. The table path keeps the same budget.
pub const MAX_TEXT_BYTES: usize = 64 << 20;

/// The limits a recipient list keeps.
pub const RECIPIENT_LIMITS: CsvLimits = CsvLimits { fields: MAX_FIELDS, cells: MAX_CELLS, text: MAX_TEXT_BYTES };

pub(super) fn cell(x: &Value) -> String {
    match x {
        Value::Null => String::new(),
        Value::String(t) => t.clone(),
        other => other.to_string(),
    }
}

/// A JSON value as a recipient cell; a JSON number is a stored number.
fn json_cell(x: &Value) -> Cell {
    Cell { text: cell(x), number: x.as_f64().filter(|n| n.is_finite()) }
}

/// A recipient table from `rows` (objects keyed by field, or arrays in `fields` order). Without
/// `fields`, the columns are the objects' keys.
fn table_from_rows(fields: Option<&Vec<Value>>, arr: &[Value]) -> Result<(Vec<String>, Vec<Vec<Cell>>), CmdError> {
    let headers: Vec<String> = match fields {
        Some(f) => f.iter().take(MAX_FIELDS).map(|h| cell(h).trim().to_string()).collect(),
        None => {
            if arr.iter().any(Value::is_array) {
                return Err(CmdError::Params("`fields` is required when `rows` are arrays".into()));
            }
            let mut headers: Vec<String> = Vec::new();
            for o in arr.iter().filter_map(Value::as_object) {
                for k in o.keys() {
                    if !headers.contains(k) && headers.len() < MAX_FIELDS {
                        headers.push(k.clone());
                    }
                }
            }
            headers
        }
    };
    let rows = arr
        .iter()
        .take(MAX_RECORDS)
        .filter_map(|r| match r {
            Value::Array(cells) => Some((0..headers.len()).map(|i| cells.get(i).map(json_cell).unwrap_or_default()).collect()),
            Value::Object(o) => Some(headers.iter().map(|h| o.get(h).map(json_cell).unwrap_or_default()).collect()),
            _ => None,
        })
        .collect();
    Ok((headers, rows))
}

/// Skip unquoted blank prefix lines only when a text recipient list has a header.
/// Headerless lists and the shared CSV reader keep whitespace records.
fn recipient_csv(text: &str, headers: bool) -> Result<Vec<Vec<String>>, CmdError> {
    let prefix = text
        .split_inclusive(['\n', '\r'])
        .take_while(|line| headers && line.trim().is_empty())
        .fold(0_usize, |bytes, line| bytes.saturating_add(line.len()));
    parse_csv(text.get(prefix..).unwrap_or_default(), &RECIPIENT_LIMITS)
}

pub(super) fn recipients(s: &mut Session, v: &Value) -> CmdResult {
    let mut sheet = Value::Null;
    let (headers, rows) = if let Some(arr) = v.get("rows").and_then(Value::as_array) {
        table_from_rows(v.get("fields").and_then(Value::as_array), arr)?
    } else {
        let all = if let Some(c) = p::str(v, "csv") {
            let c = c.strip_prefix('\u{feff}').unwrap_or(c);
            text_cells(recipient_csv(c, p::bool(v, "headers").unwrap_or(true))?)
        } else {
            let (bytes, ext) = if let Some(d) = p::str(v, "data") {
                let b = crate::cmd::insert::base64_decode(d.trim()).ok_or_else(|| CmdError::Params("`data` isn't valid base64".into()))?;
                (b, p::str(v, "path").and_then(extension))
            } else if let Some(path) = p::str(v, "path") {
                (read_file(path)?, extension(path))
            } else {
                return Err(CmdError::Params("`csv`, `path`, `data` or `rows` required".into()));
            };
            // A spreadsheet by its contents, or by its name unless it is really text (a CSV or tab-
            // separated export named .xls, as some programs write).
            let named = ext.as_deref().is_some_and(wordcraft_formats::sheet::is_extension);
            let text = wordcraft_formats::txt::is_text(&bytes);
            let spreadsheet = wordcraft_formats::sheet::detect(&bytes).is_some() || (named && !text);
            if named && !spreadsheet {
                let text = decode(&bytes, v)?;
                let text = text.trim_start().trim_start_matches('\u{feff}');
                if text.starts_with("<?xml") {
                    return Err(CmdError::Failed(
                        "this spreadsheet file is an XML spreadsheet, not a workbook; open it in a spreadsheet program, save it as .xlsx or .csv and select it again"
                            .into(),
                    ));
                }
                if text.starts_with('<') {
                    return Err(CmdError::Failed(
                        "this spreadsheet file is a web page (HTML), not a workbook; open it in a spreadsheet program, save it as .xlsx or .csv and select it again"
                            .into(),
                    ));
                }
            }
            if spreadsheet {
                use wordcraft_formats::sheet::{Pick, read_cells, sheet_names};
                let pick = match v.get("sheet") {
                    Some(Value::String(n)) => Pick::Name(n.as_str()),
                    Some(x) if x.as_u64().is_some_and(|n| n >= 1) => {
                        Pick::Index(usize::try_from(x.as_u64().unwrap_or(1).saturating_sub(1)).unwrap_or(usize::MAX))
                    }
                    Some(Value::Null) | None => {
                        let names = sheet_names(&bytes).map_err(CmdError::Failed)?;
                        if names.len() > 1 {
                            return Ok(json!({"sheets": names, "chooseSheet": true}));
                        }
                        Pick::Index(0)
                    }
                    Some(_) => return Err(CmdError::Params("`sheet` must be a sheet name or positive integer (1 = the first sheet)".into())),
                };
                let (names, rows) = read_cells(&bytes, pick).map_err(CmdError::Failed)?;
                let chosen = match pick {
                    Pick::Index(i) => names.get(i).cloned(),
                    Pick::Name(n) => {
                        names.iter().find(|s| s.as_str() == n).or_else(|| names.iter().find(|s| s.eq_ignore_ascii_case(n.trim()))).cloned()
                    }
                };
                sheet = json!(chosen);
                rows
            } else {
                text_cells(recipient_csv(&decode(&bytes, v)?, p::bool(v, "headers").unwrap_or(true))?)
            }
        };
        header_split(all, p::bool(v, "headers").unwrap_or(true))?
    };
    let (rows, numbers): (Vec<Vec<String>>, Vec<Vec<Option<f64>>>) =
        rows.into_iter().map(|r| r.into_iter().map(|c| (c.text, c.number)).unzip()).unzip();
    s.merge.headers = headers;
    s.merge.source = rows.clone();
    s.merge.numbers = numbers;
    s.merge.order = (0..rows.len()).collect();
    s.merge.rows = rows;
    s.merge.filter.clear();
    s.merge.sort.clear();
    s.merge.record = 0;
    if s.merge.rows.is_empty() {
        s.merge.preview = false;
    }
    refresh_shown(s);
    let mut r = json!({"fields": s.merge.headers, "records": s.merge.rows.len()});
    if !sheet.is_null() {
        r["sheet"] = sheet;
    }
    Ok(r)
}

/// A text list's records as cells: text, never a stored number.
fn text_cells(rows: Vec<Vec<String>>) -> Vec<Vec<Cell>> {
    rows.into_iter().map(|r| r.into_iter().map(|text| Cell { text, number: None }).collect()).collect()
}

/// After Edit Recipient List: a cell whose text is as it was keeps the number the list before
/// stored for it (`headers`, `source`, `numbers`); a typed cell stays text, read in the
/// document's language. A record is the one before with the same text in every field the two
/// lists share; an edited, added or moved record's cell keeps a field's stored number when that
/// text in that field was always the same stored number before.
pub(super) fn keep_stored_numbers(m: &mut super::MergeState, headers: &[String], source: &[Vec<String>], numbers: &[Vec<Option<f64>>]) {
    use std::collections::{HashMap, VecDeque};
    if numbers.iter().all(|r| r.iter().all(Option::is_none)) {
        return;
    }
    // For each field now, its column before.
    let was: Vec<Option<usize>> = m.headers.iter().map(|h| headers.iter().position(|o| o.eq_ignore_ascii_case(h))).collect();
    let stored = |j: usize, c: usize| numbers.get(j).and_then(|r| r.get(c)).copied().flatten();
    // Records before by their text in the shared fields (in the order of the fields now).
    let mut same: HashMap<Vec<&str>, VecDeque<usize>> = HashMap::new();
    // A field's text before and the number it stored, if every cell with that text stored it.
    let mut by_text: HashMap<(usize, &str), Option<f64>> = HashMap::new();
    for (j, row) in source.iter().enumerate() {
        let key = was.iter().map(|c| c.and_then(|c| row.get(c)).map_or("", String::as_str)).collect();
        same.entry(key).or_default().push_back(j);
        for (c, t) in row.iter().enumerate() {
            let n = stored(j, c);
            by_text.entry((c, t.as_str())).and_modify(|k| *k = k.filter(|k| Some(*k) == n)).or_insert(n);
        }
    }
    for (i, row) in m.source.iter().enumerate() {
        let key: Vec<&str> = was.iter().zip(row).map(|(c, t)| if c.is_some() { t.as_str() } else { "" }).collect();
        let j = same.get_mut(&key).and_then(VecDeque::pop_front);
        let Some(now) = m.numbers.get_mut(i) else { continue };
        for ((n, t), c) in now.iter_mut().zip(row).zip(&was) {
            let Some(c) = *c else { continue };
            if n.is_none() {
                *n = match j {
                    Some(j) => stored(j, c),
                    None => by_text.get(&(c, t.as_str())).copied().flatten(),
                };
            }
        }
    }
}

/// A text recipient list's characters: in `encoding` when given (a label such as `gbk`,
/// `big5`, `shift_jis`, `utf-16le`, `windows-1251`), else as detected (UTF-8 or UTF-16 by BOM or
/// shape, else the legacy encoding the bytes look like: GBK, Big5, Shift_JIS, Windows-1252…).
fn decode(bytes: &[u8], v: &Value) -> Result<String, CmdError> {
    match p::str(v, "encoding").map(str::trim).filter(|e| !e.is_empty()) {
        Some(label) => wordcraft_formats::txt::decode_as(bytes, label).ok_or_else(|| CmdError::Params(format!("unknown `encoding` `{label}`"))),
        None => Ok(crate::io::decode_text(bytes)),
    }
}

/// File extensions Select Recipients › Use an Existing List… opens.
pub const RECIPIENT_EXTENSIONS: &[&str] = &["csv", "tsv", "txt", "xlsx", "xlsm", "xls", "ods"];

/// Whether a file name is a spreadsheet read as a recipient list (.xlsx, .xlsm, .xls, .ods).
pub fn is_spreadsheet_name(name: &str) -> bool {
    std::path::Path::new(name).extension().is_some_and(|e| wordcraft_formats::sheet::is_extension(&e.to_string_lossy()))
}

/// A file's extension, lower case.
fn extension(path: &str) -> Option<String> {
    std::path::Path::new(path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

fn read_file(path: &str) -> Result<Vec<u8>, CmdError> {
    crate::io::read_file(path).map_err(CmdError::Failed)
}

/// Field names and records from a table's rows: with `headers`, the first row names the fields
/// (blank names become `Column N`, repeats are numbered); otherwise every row is a record and
/// the fields are `Column 1`…`Column N`. Records are padded or cut to the fields, and capped.
fn header_split(mut all: Vec<Vec<Cell>>, headers: bool) -> Result<(Vec<String>, Vec<Vec<Cell>>), CmdError> {
    if all.is_empty() {
        return Err(CmdError::Failed("the recipient list is empty".into()));
    }
    let fields = if headers {
        let first: Vec<String> = all.remove(0).into_iter().take(MAX_FIELDS).map(|c| c.text).collect();
        wordcraft_formats::sheet::field_names(&first)
    } else {
        let width = all.iter().map(Vec::len).max().unwrap_or(0).min(MAX_FIELDS);
        (1..=width).map(|i| format!("Column {i}")).collect()
    };
    all.truncate(MAX_RECORDS);
    for r in &mut all {
        r.resize(fields.len(), Cell::default());
    }
    Ok((fields, all))
}
