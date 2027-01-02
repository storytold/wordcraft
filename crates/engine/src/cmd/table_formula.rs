//! Table formulas (Table Layout › Data › Formula): `=SUM(ABOVE)`, cell references and ranges
//! (`=SUM(B2:B4)`, `=A1*2`, `=SUM(R2C2:R4C2)`), arithmetic, and the functions Word offers in tables. A formula field
//! is re-evaluated by Update Field (F9), so its result follows the cells it reads.
//! A bookmark around a scalar in a body table cell can also be used as an operand.
//!
//! Cell references count rows from 1 at the top and columns from A at the left, by grid column.
//! ABOVE, LEFT, RIGHT and BELOW sum the first run of numbers in that direction, as Word does: the
//! cells next to the formula's cell are skipped while they hold no number (empty or text), then
//! the numbers are summed up to the next cell that holds none. A function needs its arguments:
//! `=SUM()` is a syntax error, as it is in Word.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;

use wordcraft_doc::table::{MAX_COLS, MAX_ROWS};
use wordcraft_doc::{Cell, Document, InlineObject, Path, Pos, StoryRef, Table};

use crate::CmdError;

/// The longest formula accepted, in bytes.
pub const MAX_FORMULA: usize = 512;
/// The longest numeric picture (`\#` switch) used, in characters.
const MAX_PICTURE: usize = 64;
/// The deepest nesting of parentheses, function calls, unary signs and `^` chains.
const MAX_DEPTH: usize = 32;
/// Work shared by every table formula in one Update Fields pass, or one standalone evaluation.
/// A visit costs at least one unit, plus one per extra block and per KiB of text.
pub const MAX_CELL_VISITS: usize = 100_000;

/// Evaluate `formula` (with or without its leading `=`) for the cell in row `r`, cell index `c`.
pub fn evaluate(t: &Table, r: usize, c: usize, formula: &str) -> Result<f64, CmdError> {
    evaluate_with(t, None, None, r, c, formula)
}

pub fn evaluate_with(
    t: &Table,
    doc: Option<&wordcraft_doc::Document>,
    default_lang: Option<&str>,
    r: usize,
    c: usize,
    formula: &str,
) -> Result<f64, CmdError> {
    evaluate_in(t, doc, default_lang, r, c, formula, &FormulaPass::default())
}

fn evaluate_in(
    t: &Table,
    doc: Option<&Document>,
    default_lang: Option<&str>,
    r: usize,
    c: usize,
    formula: &str,
    pass: &FormulaPass,
) -> Result<f64, CmdError> {
    pass.check()?;
    if formula.len() > MAX_FORMULA {
        return Err(syntax(format!("the formula is longer than {MAX_FORMULA} characters")));
    }
    let body = formula.trim();
    let body = body.strip_prefix('=').unwrap_or(body);
    let mut parser = Parser { toks: tokenize(body)?, pos: 0, depth: 0 };
    let expr = parser.compare()?;
    if parser.pos != parser.toks.len() {
        return Err(syntax("unexpected text after the formula".into()));
    }
    let here = Here { t, doc, default_lang, r, c, g: t.grid_col(r, c), pass };
    match eval(&expr, &here)? {
        Val::Num(x) => finite(x),
        Val::List(_) => Err(syntax("a range or ABOVE/LEFT/RIGHT/BELOW needs a function, such as SUM".into())),
    }
}

/// The text a formula result shows: a whole number as is, otherwise two decimals.
pub fn format_result(v: f64) -> String {
    wordcraft_doc::locale_number::format_number(v, None)
}

/// The text a formula field shows: its result under its `\#` numeric picture when it has one (see
/// [`format_picture`]), otherwise as [`format_result`] shows it, and then under its `\*` switches:
/// a number format such as `\* CardText`, then a capitalization switch such as `\* Upper`.
pub fn evaluate_field(t: &Table, r: usize, c: usize, instr: &str) -> Result<String, CmdError> {
    evaluate_field_with(t, None, None, r, c, instr)
}

pub fn evaluate_field_with(
    t: &Table,
    doc: Option<&wordcraft_doc::Document>,
    default_lang: Option<&str>,
    r: usize,
    c: usize,
    instr: &str,
) -> Result<String, CmdError> {
    evaluate_field_in(t, doc, default_lang, r, c, instr, &FormulaPass::default())
}

pub(crate) fn evaluate_field_in(
    t: &Table,
    doc: Option<&Document>,
    default_lang: Option<&str>,
    r: usize,
    c: usize,
    instr: &str,
    pass: &FormulaPass,
) -> Result<String, CmdError> {
    let (formula, switch) = split_switch(instr);
    let value = evaluate_in(t, doc, default_lang, r, c, formula, pass)?;
    let text = match switch.and_then(picture_of) {
        Some(picture) => format_picture(value, &picture),
        None => {
            let out_lang = match doc {
                Some(doc) => pass.output_lang(doc, t, r, c)?,
                None => None,
            };
            wordcraft_doc::locale_number::format_number(value, out_lang.as_deref().or(default_lang))
        }
    };
    Ok(match switch {
        Some(switch) => format_switches(switch, value, text),
        None => text,
    })
}

/// The text of a formula result under the field's `\*` switches, where `text` is `value` formatted
/// with the `\#` picture, or in the cell's language when there is no picture. A number format such
/// as `\* CardText`, `\* OrdText` or `\* roman` writes a whole number the format covers (up to
/// 999,999 for CardText and OrdText, 1 to 50,000 for roman, 1 to 780 for alphabetic), in lowercase
/// for CardText and OrdText. `\* Hex` writes a whole number from 0 to 4,294,967,295 in uppercase
/// hexadecimal digits. `\* DollarText` writes a result from 0 to 999,999.99 in lowercase cardinal
/// text with its first two decimals (rounded) over 100 (see
/// [`wordcraft_layout::fields::dollar_text`]). Any other result keeps its digits. The capitalization
/// switches (`\* Upper`, `\* Lower`, `\* Caps`, `\* FirstCap`) then apply to the text in order. Other
/// `\*` switches leave the text as it is. Quoted text, such as a `\#` picture, is not a switch.
fn format_switches(switches: &str, value: f64, text: String) -> String {
    use wordcraft_doc::section::NumFormat;
    let unquoted = switches.split('"').step_by(2).collect::<Vec<_>>().join(" ");
    let fmt = wordcraft_layout::fields::format_switch(&unquoted).filter(|f| *f != NumFormat::Decimal);
    match fmt {
        Some(NumFormat::DollarText) => {
            let text = wordcraft_layout::fields::dollar_text(value).unwrap_or(text);
            wordcraft_layout::fields::apply_case_switch(switches, text)
        }
        Some(fmt) if number_format_covers(fmt, value) => wordcraft_layout::fields::field_number(switches, fmt, value as u32),
        _ => wordcraft_layout::fields::apply_case_switch(switches, text),
    }
}

/// Whether the `\*` number format `fmt` writes `value`: a whole number up to 999,999 for CardText
/// and OrdText, 1 to 50,000 for roman, 1 to 780 for alphabetic, and 0 to `u32::MAX` otherwise.
pub(crate) fn number_format_covers(fmt: wordcraft_doc::section::NumFormat, value: f64) -> bool {
    use wordcraft_doc::section::NumFormat;
    let range = match fmt {
        NumFormat::CardinalText | NumFormat::OrdinalText => 0.0..=999_999.0,
        NumFormat::LowerRoman | NumFormat::UpperRoman => 1.0..=50_000.0,
        NumFormat::LowerLetter | NumFormat::UpperLetter => 1.0..=780.0,
        _ => 0.0..=f64::from(u32::MAX),
    };
    value.fract() == 0.0 && range.contains(&value)
}

/// Splits a field's switches (`\#` and `\*`) off its formula: `=SUM(ABOVE) \# "0.00"` gives the
/// formula and the switch text (from the first switch on).
pub fn split_switch(instr: &str) -> (&str, Option<&str>) {
    match [instr.find("\\#"), instr.find("\\*")].into_iter().flatten().min() {
        Some(at) => (instr[..at].trim_end(), Some(&instr[at..])),
        None => (instr, None),
    }
}

/// A table formula's picture is literal text, including backslashes inside quotes.
fn picture_of(switch: &str) -> Option<String> {
    let rest = switch[switch.find("\\#")? + 2..].trim_start();
    let picture = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => rest.split_whitespace().next().unwrap_or_default(),
    };
    bounded_picture(picture)
}

/// A merge field's picture follows an unquoted `\#` switch, with or without a space before or
/// after the switch.
/// Also return the bare argument's byte span so case scanning can skip its literal text.
pub(super) fn merge_field_picture(instr: &str) -> Option<(String, Option<Range<usize>>)> {
    if !instr.contains("\\#") {
        return None;
    }
    let mut words = super::references::field_words_with_offsets(instr);
    let (mut switch, at) = words.find_map(|word| {
        let at = if word.quoted { None } else { picture_switch_at(&word.text) };
        at.map(|at| (word, at + 2))
    })?;
    let argument = if switch.text.len() > at {
        switch.text = switch.text.split_off(at);
        switch.start += at;
        switch
    } else {
        let argument = words.next()?;
        if !argument.quoted && argument.text.starts_with('\\') {
            return None;
        }
        argument
    };
    let picture = if argument.quoted { argument.text.as_str() } else { before_merge_format_switch(&argument.text) };
    let span = (!argument.quoted).then_some(argument.start..argument.start + picture.len());
    Some((bounded_picture(picture)?, span))
}

/// Where the `\#` switch starts in an unquoted word, which may join it to the switch before it
/// (`\*Upper\#0.00`). Doubled backslashes don't start a switch.
fn picture_switch_at(word: &str) -> Option<usize> {
    let mut chars = word.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some((_, '#')) => return Some(at),
                _ => continue,
            }
        }
    }
    None
}

/// A joined general formatting switch ends an unquoted picture. Picture literals in
/// single quotes and doubled backslashes keep their original text.
fn before_merge_format_switch(picture: &str) -> &str {
    let mut chars = picture.char_indices().peekable();
    let mut quoted = false;
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' => quoted = !quoted,
            '\\' => match chars.peek().map(|&(_, next)| next) {
                Some('\\') => {
                    chars.next();
                }
                Some('*') if !quoted => return &picture[..at],
                _ => {}
            },
            _ => {}
        }
    }
    picture
}

fn bounded_picture(picture: &str) -> Option<String> {
    let picture: String = picture.chars().take(MAX_PICTURE).collect();
    (!picture.is_empty()).then_some(picture)
}

/// The text of `value` under a numeric picture, as Word's `\#` pictures read (ECMA-376 Part 1,
/// §17.16.4.2): `0` is a digit that always shows, `#` one that shows when it has a value, `x` (beside
/// the number's other items, or not part of a word) one that drops the digits on its left, or in
/// the decimals one the result is rounded at, `,` groups thousands, `.` marks the decimals, `%`
/// multiplies by 100, text in single quotes shows without them, and anything else shows as it is. Sections split by `;` give the positive, negative
/// and zero forms. In the first section a `-` before the number shows a minus for a negative result
/// and a space otherwise, and a `+` a plus, a minus, or a space for zero; without either, a negative
/// result there takes a `-` in front.
pub fn format_picture(value: f64, picture: &str) -> String {
    let sections = split_unquoted(picture, ';');
    let section_at = |i: usize| sections.get(i).copied().unwrap_or_default();
    let (section, x, first) = if value < 0.0 && sections.len() >= 2 {
        (section_at(1), -value, false)
    } else if value == 0.0 && sections.len() >= 3 {
        (section_at(2), 0.0, false)
    } else {
        (section_at(0), value.abs(), true)
    };
    let items = picture_items(section);
    const NUMBER: [char; 5] = ['#', '0', 'x', ',', '.'];
    let unquoted = |i: usize, set: &[char]| matches!(items.get(i), Some(&(c, false)) if set.contains(&c));
    // An `x` is a placeholder beside the number's other items or on its own (`x`, `$x`), and a
    // letter in a word such as `Tax`.
    let beside_number = |i: usize| unquoted(i + 1, &NUMBER) || i.checked_sub(1).is_some_and(|j| unquoted(j, &NUMBER));
    let letter = |i: usize| matches!(items.get(i), Some(&(c, false)) if c.is_alphabetic());
    let in_word = |i: usize| letter(i + 1) || i.checked_sub(1).is_some_and(letter);
    let placeholder = |i: usize| unquoted(i, &['#', '0']) || (unquoted(i, &['x']) && (beside_number(i) || !in_word(i)));
    // A `.` starts the number only when no letter comes right before it: the period in `Rs.#,##0.00`
    // or `No.0` ends the text.
    let after_letter = |i: usize| i.checked_sub(1).and_then(|j| items.get(j)).is_some_and(|&(c, _)| c.is_alphabetic());
    let starts = |i: usize| placeholder(i) || (unquoted(i, &['.']) && !after_letter(i) && placeholder(i + 1));
    let Some(start) = (0..items.len()).find(|&i| starts(i)) else { return items.iter().map(|&(c, _)| c).collect() };
    let len = items.iter().skip(start).take_while(|&&(c, quoted)| !quoted && NUMBER.contains(&c)).count();
    let (prefix, rest) = items.split_at(start);
    let (core, suffix) = rest.split_at(len.min(rest.len()));
    let core: String = core.iter().map(|&(c, _)| c).collect();
    let x = if items.iter().any(|&(c, quoted)| c == '%' && !quoted) { x * 100.0 } else { x };
    let (int_pic, frac_pic) = match core.split_once('.') {
        Some((int_pic, frac_pic)) => (int_pic, Some(frac_pic)),
        None => (core.as_str(), None),
    };
    // An `x` in the whole part keeps the digits from its place on; in the decimals, the decimals
    // end at it.
    let int_keep = int_pic.find('x').map(|at| int_pic.get(at..).unwrap_or_default().matches(['0', '#', 'x']).count());
    let frac_pic = frac_pic.map(|f| match f.find('x') {
        Some(at) => f.get(..=at).unwrap_or(f),
        None => f,
    });
    // The `0`s on the left of an `x` stand where digits are dropped: they don't pad.
    let kept_int_pic = int_pic.find('x').map_or(int_pic, |at| int_pic.get(at..).unwrap_or_default());
    let min_int = kept_int_pic.matches('0').count().min(MAX_PICTURE);
    let max_frac = frac_pic.map_or(0, |f| f.matches(['0', '#', 'x']).count()).min(15);
    let min_frac = frac_pic.map_or(0, |f| f.matches('0').count()).min(max_frac);
    let scale = 10f64.powi(max_frac as i32);
    let rounded = (x * scale).round() / scale;
    if !rounded.is_finite() {
        return format_result(value);
    }
    let digits = format!("{:.*}", max_frac, rounded);
    let (whole, decimals) = match digits.split_once('.') {
        Some((whole, decimals)) => (whole.to_string(), decimals.to_string()),
        None => (digits.clone(), String::new()),
    };
    let whole = match int_keep {
        Some(keep) => whole.get(whole.len().saturating_sub(keep)..).unwrap_or_default().to_string(),
        None => whole,
    };
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() && min_int == 0 { String::new() } else { format!("{whole:0>min_int$}") };
    let whole = if int_pic.contains(',') { group_thousands(&whole) } else { whole };
    let mut decimals = decimals;
    while decimals.len() > min_frac && decimals.ends_with('0') {
        decimals.pop();
    }
    let mut body = whole;
    if !decimals.is_empty() {
        body.push('.');
        body.push_str(&decimals);
    }
    let negative = first && value < 0.0 && rounded != 0.0;
    let mut signed = false;
    let mut out = String::new();
    for &(c, quoted) in prefix {
        out.push(match c {
            '-' | '+' if first && !quoted => {
                signed = true;
                if negative {
                    '-'
                } else if c == '+' && rounded != 0.0 {
                    '+'
                } else {
                    ' '
                }
            }
            c => c,
        });
    }
    if negative && !signed {
        out.insert(0, '-');
    }
    out.push_str(&body);
    out.extend(suffix.iter().map(|&(c, _)| c));
    out
}

/// `text` split at each `sep` outside single quotes.
fn split_unquoted(text: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut from, mut quoted) = (0, false);
    for (at, c) in text.char_indices() {
        if c == '\'' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            parts.push(text.get(from..at).unwrap_or_default());
            from = at + c.len_utf8();
        }
    }
    parts.push(text.get(from..).unwrap_or_default());
    parts
}

/// The characters of a picture section, each with whether it is in single quotes (text), without
/// the quotes themselves. An unclosed quote runs to the end.
fn picture_items(section: &str) -> Vec<(char, bool)> {
    let mut quoted = false;
    section
        .chars()
        .filter_map(|c| {
            if c == '\'' {
                quoted = !quoted;
                None
            } else {
                Some((c, quoted))
            }
        })
        .collect()
}

/// `1234567` → `1,234,567`.
fn group_thousands(digits: &str) -> String {
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A cell's number as a formula or a sort key reads it: surrounding spaces, currency signs,
/// thousands separators and `%` are ignored, and accounting negatives in parentheses count as
/// negative. Anything else (letters included) makes the cell text, not a number.
pub fn parse_number(text: &str, lang: Option<&str>) -> Option<f64> {
    let t = text.trim();
    let (t, negative) = match t.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        Some(inner) => (inner.trim(), true),
        None => (t, false),
    };
    if let Some(x) = wordcraft_doc::locale_number::parse_number(t, lang) {
        let x = if negative { -x.abs() } else { x };
        return x.is_finite().then_some(x);
    }
    // The legacy fallback accepts point decimals and exponents. A comma there must still be
    // valid thousands grouping in the mantissa, not a character to discard from any number.
    if t.contains(',') {
        let (mantissa, exponent) = t.split_once(['e', 'E']).unwrap_or((t, ""));
        if exponent.contains(',') {
            return None;
        }
        // A sign may come before the `৳` (`-৳1,234`), which the locale parser doesn't know.
        let mantissa = mantissa.trim();
        let mantissa = mantissa.strip_prefix(['-', '+']).unwrap_or(mantissa);
        let mantissa = mantissa.trim_matches(|c: char| c == '৳' || c.is_whitespace());
        if wordcraft_doc::locale_number::parse_number(mantissa, None).is_none() && !lakh_grouped(mantissa) {
            return None;
        }
    }
    let cleaned: String = t.chars().filter(|c| !matches!(c, ',' | '$' | '€' | '£' | '¥' | '৳' | '%') && !c.is_whitespace()).collect();
    if cleaned.is_empty() || !cleaned.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')) {
        return None;
    }
    let x = cleaned.parse::<f64>().ok()?;
    let x = if negative { -x } else { x };
    x.is_finite().then_some(x)
}

/// Whether `s` is grouped the Indian and Bangladeshi way (`1,23,456.50`): a last group of three
/// digits, every earlier one of two and the first of one or two, then an optional point decimal.
fn lakh_grouped(s: &str) -> bool {
    let s = s.trim_matches(|c: char| matches!(c, '$' | '€' | '£' | '¥' | '৳' | '%') || c.is_whitespace());
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let digits = |g: &str, n: usize| g.len() == n && g.bytes().all(|b| b.is_ascii_digit());
    let mut groups = int.rsplit(',');
    if !groups.next().is_some_and(|g| digits(g, 3)) {
        return false;
    }
    let earlier: Vec<&str> = groups.collect();
    let Some((first, middle)) = earlier.split_last() else {
        return false;
    };
    (digits(first, 1) || digits(first, 2))
        && !first.starts_with('0')
        && middle.iter().all(|g| digits(g, 2))
        && frac.bytes().all(|b| b.is_ascii_digit())
}

/// The number in a cell, if its text is one.
pub(crate) fn cell_number_in(c: &Cell, lang: Option<&str>) -> Option<f64> {
    parse_number(&super::table::cell_text(c), lang)
}

fn syntax(msg: String) -> CmdError {
    CmdError::Failed(format!("syntax error: {msg}"))
}

fn finite(x: f64) -> Result<f64, CmdError> {
    if x.is_finite() { Ok(x) } else { Err(CmdError::Failed("the result is not a number".into())) }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    /// A function, keyword, cell reference or bookmark name, with ASCII letters upper-cased.
    Name(String),
    Op(char),
    /// A comparison: `=`, `<>`, `<`, `<=`, `>` or `>=`.
    Cmp(&'static str),
}

fn parse_num_token(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<Tok, CmdError> {
    let mut lit = String::new();
    while let Some(&d) = chars.peek() {
        if d.is_ascii_digit() || d == '.' {
            lit.push(d);
            chars.next();
        } else {
            break;
        }
    }
    let x = lit.parse::<f64>().map_err(|_| syntax(format!("`{lit}` isn't a number")))?;
    Ok(Tok::Num(x))
}

fn parse_name_token(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Tok {
    let mut name = String::new();
    while let Some(&d) = chars.peek() {
        if d.is_alphanumeric() || d == '_' {
            name.push(d.to_ascii_uppercase());
            chars.next();
        } else {
            break;
        }
    }
    Tok::Name(name)
}

fn parse_cmp_token(ch: char, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Tok {
    chars.next();
    let next = chars.peek().copied();
    let (op, longer) = match (ch, next) {
        ('<', Some('=')) => ("<=", true),
        ('<', Some('>')) => ("<>", true),
        ('>', Some('=')) => (">=", true),
        ('<', _) => ("<", false),
        ('>', _) => (">", false),
        _ => ("=", false),
    };
    if longer {
        chars.next();
    }
    Tok::Cmp(op)
}

fn tokenize(s: &str) -> Result<Vec<Tok>, CmdError> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
        } else if ch.is_ascii_digit() || ch == '.' {
            out.push(parse_num_token(&mut chars)?);
        } else if ch.is_alphabetic() || ch == '_' {
            out.push(parse_name_token(&mut chars));
        } else if matches!(ch, '+' | '-' | '*' | '/' | '^' | '(' | ')' | ',' | ':') {
            out.push(Tok::Op(ch));
            chars.next();
        } else if matches!(ch, '<'..='>') {
            out.push(parse_cmp_token(ch, &mut chars));
        } else {
            return Err(syntax(format!("`{ch}` isn't part of a formula")));
        }
    }
    Ok(out)
}

/// The keywords that name the cells next to the formula's cell.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    Above,
    Left,
    Right,
    Below,
}

#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    /// A cell: (row, grid column).
    Cell(usize, usize, String),
    Bookmark(String),
    /// A rectangle of cells: (row0, grid col0, row1, grid col1), inclusive.
    Range(usize, usize, usize, usize),
    Side(Side),
    Neg(Box<Expr>),
    Bin(char, Box<Expr>, Box<Expr>),
    /// A comparison: 1 when it holds, 0 when it doesn't.
    Cmp(&'static str, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn peek_op(&self, c: char) -> bool {
        matches!(self.toks.get(self.pos), Some(Tok::Op(x)) if *x == c)
    }

    fn eat_op(&mut self, c: char) -> bool {
        let hit = self.peek_op(c);
        if hit {
            self.pos += 1;
        }
        hit
    }

    fn enter(&mut self) -> Result<(), CmdError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { Err(syntax("the formula is nested too deeply".into())) } else { Ok(()) }
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// The loosest level: one comparison of two sums (comparisons don't chain).
    fn compare(&mut self) -> Result<Expr, CmdError> {
        let lhs = self.expr()?;
        let Some(Tok::Cmp(op)) = self.toks.get(self.pos).cloned() else { return Ok(lhs) };
        self.pos += 1;
        let rhs = self.expr()?;
        Ok(Expr::Cmp(op, Box::new(lhs), Box::new(rhs)))
    }

    fn expr(&mut self) -> Result<Expr, CmdError> {
        let mut lhs = self.term()?;
        loop {
            let op = if self.eat_op('+') {
                '+'
            } else if self.eat_op('-') {
                '-'
            } else {
                return Ok(lhs);
            };
            let rhs = self.term()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn term(&mut self) -> Result<Expr, CmdError> {
        let mut lhs = self.power()?;
        loop {
            let op = if self.eat_op('*') {
                '*'
            } else if self.eat_op('/') {
                '/'
            } else {
                return Ok(lhs);
            };
            let rhs = self.power()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn power(&mut self) -> Result<Expr, CmdError> {
        let base = self.unary()?;
        if self.eat_op('^') {
            // `^` is right-associative, so each one in a chain nests one level deeper.
            self.enter()?;
            let exp = self.power()?;
            self.leave();
            return Ok(Expr::Bin('^', Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }

    fn unary(&mut self) -> Result<Expr, CmdError> {
        if self.eat_op('-') {
            self.enter()?;
            let inner = self.unary()?;
            self.leave();
            return Ok(Expr::Neg(Box::new(inner)));
        }
        if self.eat_op('+') {
            self.enter()?;
            let inner = self.unary()?;
            self.leave();
            return Ok(inner);
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, CmdError> {
        let Some(tok) = self.toks.get(self.pos).cloned() else {
            return Err(syntax("the formula ends too soon".into()));
        };
        self.pos += 1;
        match tok {
            Tok::Num(x) => Ok(Expr::Num(x)),
            Tok::Op('(') => {
                self.enter()?;
                let inner = self.compare()?;
                if !self.eat_op(')') {
                    return Err(syntax("a `(` is missing its `)`".into()));
                }
                self.leave();
                Ok(inner)
            }
            Tok::Name(name) => {
                if self.eat_op('(') {
                    self.enter()?;
                    let mut args = Vec::new();
                    if !self.eat_op(')') {
                        loop {
                            args.push(self.compare()?);
                            if self.eat_op(')') {
                                break;
                            }
                            if !self.eat_op(',') {
                                return Err(syntax(format!("`{name}` needs `,` or `)` between its arguments")));
                            }
                        }
                    }
                    self.leave();
                    return Ok(Expr::Call(name, args));
                }
                // A declared row/column address must stay an address even when it is out of bounds.
                if row_column_parts(&name).is_some() && cell_ref(&name).is_none() {
                    return Err(syntax(format!("`{name}` isn't a cell reference or a function")));
                }
                let side = match name.as_str() {
                    "ABOVE" => Some(Side::Above),
                    "LEFT" => Some(Side::Left),
                    "RIGHT" => Some(Side::Right),
                    "BELOW" => Some(Side::Below),
                    _ => None,
                };
                if let Some(side) = side {
                    return Ok(Expr::Side(side));
                }
                // TRUE and FALSE need no parentheses.
                if matches!(name.as_str(), "TRUE" | "FALSE") {
                    return Ok(Expr::Call(name, Vec::new()));
                }
                self.reference(name)
            }
            Tok::Op(c) => Err(syntax(format!("`{c}` is in the wrong place"))),
            Tok::Cmp(op) => Err(syntax(format!("`{op}` is in the wrong place"))),
        }
    }

    fn reference(&mut self, name: String) -> Result<Expr, CmdError> {
        let Some((row, col)) = cell_ref(&name) else {
            if self.peek_op(':') || !super::insert::bookmark_name_ok(&name) {
                return Err(syntax(format!("`{name}` isn't a cell reference or a bookmark")));
            }
            return Ok(Expr::Bookmark(name));
        };
        if self.eat_op(':') {
            let Some(Tok::Name(other)) = self.toks.get(self.pos).cloned() else {
                return Err(syntax("a range ends with a cell reference, such as B4".into()));
            };
            self.pos += 1;
            let (row2, col2) = cell_ref(&other).ok_or_else(|| syntax(format!("`{other}` isn't a cell reference")))?;
            return Ok(Expr::Range(row.min(row2), col.min(col2), row.max(row2), col.max(col2)));
        }
        Ok(Expr::Cell(row, col, name))
    }
}

/// The decimal row and column of a fully specified same-table `RnCn` operand.
fn row_column_parts(name: &str) -> Option<(&str, &str)> {
    let (row, col) = name.strip_prefix('R')?.split_once('C')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|ch| ch.is_ascii_digit());
    (digits(row) && digits(col)).then_some((row, col))
}

/// `B4` and `R4C2` both refer to zero-based row 3, grid column 1.
fn cell_ref(name: &str) -> Option<(usize, usize)> {
    if let Some((row, col)) = row_column_parts(name) {
        let row = row.parse::<usize>().ok()?.checked_sub(1)?;
        let col = col.parse::<usize>().ok()?.checked_sub(1)?;
        return (row < MAX_ROWS && col < MAX_COLS).then_some((row, col));
    }
    let letters: String = name.chars().take_while(char::is_ascii_alphabetic).collect();
    let digits = name.get(letters.len()..)?;
    if letters.is_empty() || digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let col = letters.bytes().try_fold(0usize, |acc, b| acc.checked_mul(26)?.checked_add((b.to_ascii_uppercase() - b'A') as usize + 1))? - 1;
    let row = digits.parse::<usize>().ok()?.checked_sub(1)?;
    (col < MAX_COLS && row < MAX_ROWS).then_some((row, col))
}

/// State for one update, including the body bookmark index built on first use.
#[derive(Default)]
pub(crate) struct FormulaPass {
    bookmarks: OnceCell<HashMap<String, (String, Path)>>,
    visits: std::cell::Cell<usize>,
}

impl FormulaPass {
    fn check(&self) -> Result<(), CmdError> {
        if self.visits.get() > MAX_CELL_VISITS { Err(CmdError::Failed("Formula too complex".into())) } else { Ok(()) }
    }

    fn visit(&self, n: usize) -> Result<(), CmdError> {
        self.visits.set(self.visits.get().saturating_add(n));
        self.check()
    }

    // Count stored text and inline results before allocating or scanning their contents.
    fn paragraph_bytes(&self, p: &wordcraft_doc::Paragraph) -> Result<usize, CmdError> {
        self.visit(p.len() / 1024)?;
        let extra = p.objects.iter().fold(0usize, |n, obj| n.saturating_add(obj.plain_text().len()));
        self.visit((p.len() % 1024).saturating_add(extra) / 1024)?;
        Ok(p.len().saturating_add(extra))
    }

    fn cell_bytes(&self, cell: &Cell) -> Result<usize, CmdError> {
        self.visit(cell.blocks.len().max(1))?;
        let mut bytes = 0usize;
        for p in cell.blocks.iter().filter_map(|b| b.as_para()) {
            bytes = bytes.saturating_add(self.paragraph_bytes(p)?);
        }
        Ok(bytes)
    }

    fn output_lang(&self, doc: &Document, t: &Table, r: usize, c: usize) -> Result<Option<String>, CmdError> {
        let own = t.rows.get(r).and_then(|row| row.cells.get(c));
        let fallback = t.rows.iter().flat_map(|row| &row.cells).take(100);
        for cell in own.into_iter().chain(fallback) {
            if let Some(lang) = self.lookup_cell_lang(doc, cell)? {
                return Ok(Some(lang));
            }
        }
        Ok(None)
    }

    /// [`cell_lang`], charging only the blocks examined up to the paragraph that supplies the language.
    fn lookup_cell_lang(&self, doc: &Document, cell: &Cell) -> Result<Option<String>, CmdError> {
        if cell.blocks.is_empty() {
            self.visit(1)?;
        }
        for block in &cell.blocks {
            self.visit(1)?;
            let Some(para) = block.as_para() else { continue };
            self.paragraph_bytes(para)?;
            if contributes_text(para) {
                return Ok(super::para_lang(doc, para));
            }
        }
        Ok(None)
    }

    fn find(&self, doc: &Document, name: &str) -> Option<&(String, Path)> {
        self.bookmarks
            .get_or_init(|| {
                let mut paths = HashMap::new();
                for (name, pos) in doc.bookmarks() {
                    paths.entry(name.to_ascii_uppercase()).or_insert((name, pos.path));
                }
                paths
            })
            .get(name)
    }
}

/// Read the language of the first meaningful contribution to the bookmark's plain text.
fn bookmark_operand_lang(doc: &Document, para: &wordcraft_doc::Paragraph) -> Option<String> {
    let mut objects = para.objects.iter();
    let off = para.text.char_indices().find_map(|(off, ch)| {
        let contributes = if ch == wordcraft_doc::para::OBJ {
            objects.next().is_some_and(|object| !object.plain_text().trim().is_empty())
        } else {
            !ch.is_whitespace()
        };
        contributes.then_some(off)
    })?;
    doc.styles.resolve_char(para.props.style.as_deref(), para.props_of_char(off)).lang
}

/// First paragraph contributing non-blank plain text, without expanding its field results.
fn cell_lang(doc: &Document, cell: &Cell) -> Option<String> {
    let para = cell.blocks.iter().filter_map(|b| b.as_para()).find(|p| contributes_text(p))?;
    super::para_lang(doc, para)
}

fn contributes_text(p: &wordcraft_doc::Paragraph) -> bool {
    p.text.chars().any(|ch| ch != wordcraft_doc::para::OBJ && !ch.is_whitespace()) || p.objects.iter().any(|obj| !obj.plain_text().trim().is_empty())
}

/// The byte length of a paragraph's plain text, with each field result in place of its marker.
/// Call it only after the paragraph has been charged to the pass.
fn expanded_len(p: &wordcraft_doc::Paragraph) -> usize {
    let obj = wordcraft_doc::para::OBJ;
    let markers = p.text.chars().filter(|&ch| ch == obj).count();
    let results = p.objects.iter().take(markers).fold(0usize, |n, o| n.saturating_add(o.plain_text().len()));
    (p.len().saturating_sub(markers * obj.len_utf8())).saturating_add(results)
}

/// Where the formula's cell sits.
struct Here<'a> {
    t: &'a Table,
    doc: Option<&'a wordcraft_doc::Document>,
    default_lang: Option<&'a str>,
    r: usize,
    c: usize,
    g: usize,
    pass: &'a FormulaPass,
}

impl Here<'_> {
    fn cell_number(&self, c: &Cell) -> Result<Option<f64>, CmdError> {
        // The charge counts stored markers; the parsing limit below counts the text as read.
        self.pass.cell_bytes(c)?;
        // A single paragraph can be read in place, even when padded with lots of whitespace.
        let plain = match c.blocks.as_slice() {
            [block] => block.as_para().filter(|p| p.objects.is_empty()).map(|p| p.text.trim()),
            _ => None,
        };
        let text_len = plain.map_or_else(
            || {
                // Paragraphs are joined by one separator each.
                let paras = c.blocks.iter().filter_map(|b| b.as_para());
                let (count, len) = paras.fold((0usize, 0usize), |(n, len), p| (n + 1, len.saturating_add(expanded_len(p))));
                len.saturating_add(count.saturating_sub(1))
            },
            str::len,
        );
        if text_len > 1024 {
            return Ok(None);
        }
        let lang = self.doc.and_then(|doc| cell_lang(doc, c));
        let lang = lang.as_deref().or(self.default_lang);
        Ok(match plain {
            Some(text) => parse_number(text, lang),
            None => cell_number_in(c, lang),
        })
    }

    /// Read a paired bookmark within one cell. Field results are read as stored,
    /// just as they are for a cell reference. A bookmark in the formula's own cell is ignored.
    fn bookmark_number(&self, name: &str) -> Result<Option<f64>, CmdError> {
        self.pass.visit(1)?;
        self.bookmark_value(name)
    }

    /// `Ok(None)` when the bookmark is missing or holds no single number; an error only
    /// when the scan of its cell exceeds the visit budget.
    fn bookmark_value(&self, name: &str) -> Result<Option<f64>, CmdError> {
        let Some(doc) = self.doc else { return Ok(None) };
        let Some((name, path)) = self.pass.find(doc, name) else { return Ok(None) };
        let Some((table_path, r, c)) = path.cell() else { return Ok(None) };
        let Some(table) = doc.table(StoryRef::Body, &table_path) else { return Ok(None) };
        if self.r == r && self.c == c && std::ptr::eq(table, self.t) {
            return Ok(None);
        }
        let Some(para) = doc.para(StoryRef::Body, path) else { return Ok(None) };
        self.pass.paragraph_bytes(para)?;
        let Some(start) = para
            .objects_with_offsets()
            .find_map(|(off, obj)| matches!(obj, InlineObject::BookmarkStart { name: found } if found == name).then_some(off))
        else {
            return Ok(None);
        };
        // A whole-cell bookmark can include empty paragraphs around the value.
        // Stop at the cell boundary or a nested table, even if the end lies beyond it.
        // Each block examined is charged to the budget, which also bounds the span copied below.
        let Some(blocks) = doc.container(StoryRef::Body, path) else { return Ok(None) };
        let mut to = None;
        for (i, block) in blocks.iter().enumerate().skip(path.last()) {
            self.pass.visit(1)?;
            let Some(para) = block.as_para() else { break };
            if i != path.last() {
                self.pass.paragraph_bytes(para)?;
            }
            let after = (i == path.last()).then_some(start);
            if let Some(end) = super::insert::bookmark_end_in_paragraph(para, name, after) {
                to = Some(Pos::new(StoryRef::Body, path.with_last(i), end));
                break;
            }
        }
        let Some(to) = to else { return Ok(None) };
        let from = Pos::new(StoryRef::Body, path.clone(), start + wordcraft_doc::para::OBJ.len_utf8());
        let marked = doc.copy_range(&from, &to);
        let mut values = marked.blocks.iter().filter_map(|b| {
            let p = b.as_para()?;
            let text = p.plain_text();
            (!text.trim().is_empty()).then_some((p, text))
        });
        let Some((p, text)) = values.next() else { return Ok(None) };
        if values.next().is_some() {
            return Ok(None);
        }
        let lang = bookmark_operand_lang(doc, p);
        Ok(parse_number(&text, lang.as_deref().or(self.default_lang)))
    }

    /// The number in the cell covering grid column `g` of row `r`, counted against the budget.
    fn number_at(&self, r: usize, g: usize) -> Result<Option<f64>, CmdError> {
        let Some(c) = self.t.cell_at_grid(r, g).and_then(|ci| self.t.rows.get(r)?.cells.get(ci)) else {
            self.pass.visit(1)?;
            return Ok(None);
        };
        self.cell_number(c)
    }
}

enum Val {
    Num(f64),
    List(Vec<f64>),
}

fn eval(e: &Expr, here: &Here) -> Result<Val, CmdError> {
    Ok(match e {
        Expr::Num(x) => Val::Num(*x),
        Expr::Cell(row, col, name) => {
            let x = here.number_at(*row, *col)?.ok_or_else(|| CmdError::Failed(format!("{name} doesn't hold a number")))?;
            Val::Num(x)
        }
        Expr::Bookmark(name) => {
            let x = here.bookmark_number(name)?.ok_or_else(|| CmdError::Failed(format!("Bookmark `{name}` doesn't hold a number")))?;
            Val::Num(x)
        }
        Expr::Range(r0, g0, r1, g1) => {
            // Only the part of the range inside the table holds cells.
            let mut v = Vec::new();
            let (r_end, g_end) = (here.t.rows.len().min(r1.saturating_add(1)), here.t.cols().min(g1.saturating_add(1)));
            for row in *r0..r_end {
                let mut last_ci = None;
                for g in *g0..g_end {
                    let ci = here.t.cell_at_grid(row, g);
                    if ci.is_some() && ci == last_ci {
                        continue;
                    }
                    last_ci = ci;
                    v.extend(here.number_at(row, g)?);
                }
            }
            Val::List(v)
        }
        Expr::Side(side) => Val::List(side_numbers(here, *side)?),
        Expr::Neg(inner) => Val::Num(-scalar(eval(inner, here)?)?),
        Expr::Bin(op, a, b) => {
            let (x, y) = (scalar(eval(a, here)?)?, scalar(eval(b, here)?)?);
            Val::Num(match op {
                '+' => x + y,
                '-' => x - y,
                '*' => x * y,
                '/' => {
                    if y == 0.0 {
                        return Err(CmdError::Failed("division by zero".into()));
                    }
                    x / y
                }
                _ => {
                    let p = x.powf(y);
                    finite(p)?
                }
            })
        }
        Expr::Cmp(op, a, b) => {
            let (x, y) = (scalar(eval(a, here)?)?, scalar(eval(b, here)?)?);
            let holds = match *op {
                "=" => x == y,
                "<>" => x != y,
                "<" => x < y,
                "<=" => x <= y,
                ">" => x > y,
                _ => x >= y,
            };
            Val::Num(truth(holds))
        }
        Expr::Call(name, args) => Val::Num(call(name, args, here)?),
    })
}

/// A truth value as a formula reads it: 1 for true, 0 for false.
fn truth(holds: bool) -> f64 {
    if holds { 1.0 } else { 0.0 }
}

/// A value that must be one number (arithmetic and single-argument functions).
fn scalar(v: Val) -> Result<f64, CmdError> {
    match v {
        Val::Num(x) => finite(x),
        Val::List(_) => Err(syntax("a range can only be used inside a function".into())),
    }
}

/// The first run of numbers next to the formula's cell on one side (see the module note): the
/// cells are skipped while they hold no number, then summed while they do.
fn side_numbers(here: &Here, side: Side) -> Result<Vec<f64>, CmdError> {
    let mut out = Vec::new();
    let mut started = false;
    let mut take = |value: Option<f64>| -> bool {
        match value {
            Some(x) => {
                out.push(x);
                started = true;
                true
            }
            None => !started,
        }
    };
    match side {
        Side::Above => {
            for row in (0..here.r).rev() {
                if !take(here.number_at(row, here.g)?) {
                    break;
                }
            }
        }
        Side::Below => {
            for row in (here.r + 1)..here.t.rows.len() {
                if !take(here.number_at(row, here.g)?) {
                    break;
                }
            }
        }
        Side::Left | Side::Right => {
            let Some(row) = here.t.rows.get(here.r) else { return Ok(out) };
            if side == Side::Left {
                for cell in row.cells.iter().take(here.c).rev() {
                    if !take(here.cell_number(cell)?) {
                        break;
                    }
                }
            } else {
                for cell in row.cells.iter().skip(here.c.saturating_add(1)) {
                    if !take(here.cell_number(cell)?) {
                        break;
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Gather a function's arguments: numbers and lists (ranges and keywords) become one list.
fn gather(args: &[Expr], here: &Here) -> Result<Vec<f64>, CmdError> {
    let mut all = Vec::new();
    for a in args {
        match eval(a, here)? {
            Val::Num(x) => all.push(finite(x)?),
            Val::List(v) => all.extend(v),
        }
    }
    Ok(all)
}

/// The one number a single-argument function takes.
fn one(name: &str, args: &[Expr], here: &Here) -> Result<f64, CmdError> {
    match args {
        [a] => scalar(eval(a, here)?),
        _ => Err(CmdError::Failed(format!("{name} takes one argument"))),
    }
}

fn call(name: &str, args: &[Expr], here: &Here) -> Result<f64, CmdError> {
    let needs_one = matches!(
        name,
        "SUM" | "COUNT" | "AVERAGE" | "MAX" | "MIN" | "PRODUCT" | "ABS" | "INT" | "SIGN" | "ROUND" | "MOD" | "AND" | "OR" | "NOT" | "IF" | "DEFINED"
    );
    if args.is_empty() && needs_one {
        return Err(syntax(format!("{name}() needs an argument")));
    }
    match name {
        "TRUE" | "FALSE" if args.is_empty() => Ok(truth(name == "TRUE")),
        "TRUE" | "FALSE" => Err(CmdError::Failed(format!("{name} takes no arguments"))),
        "NOT" => Ok(truth(one(name, args, here)? == 0.0)),
        "AND" | "OR" => {
            let v = gather(args, here)?;
            if v.is_empty() {
                return Err(CmdError::Failed(format!("{name} has no numbers to test")));
            }
            Ok(truth(if name == "AND" { v.iter().all(|x| *x != 0.0) } else { v.iter().any(|x| *x != 0.0) }))
        }
        // Only the branch taken is worked out, so an error in the other one doesn't count.
        "IF" => match args {
            [cond, yes, no] => {
                if scalar(eval(cond, here)?)? != 0.0 {
                    scalar(eval(yes, here)?)
                } else {
                    scalar(eval(no, here)?)
                }
            }
            _ => Err(CmdError::Failed("IF takes three arguments: a condition, the value when it is true, and the value when it is false".into())),
        },
        // DEFINED is 1 when the operand evaluates and 0 when it fails.
        "DEFINED" => match args {
            [a] => Ok(truth(match eval(a, here) {
                Ok(Val::Num(value)) => value.is_finite(),
                Ok(Val::List(_)) => true,
                Err(_) => {
                    // A spent pass is not a missing value, even inside IF(DEFINED(...)).
                    here.pass.check()?;
                    false
                }
            })),
            _ => Err(CmdError::Failed("DEFINED takes one argument".into())),
        },
        "SUM" => Ok(gather(args, here)?.iter().sum()),
        "COUNT" => Ok(gather(args, here)?.len() as f64),
        "AVERAGE" => {
            let v = gather(args, here)?;
            Ok(if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 })
        }
        "MAX" => {
            let v = gather(args, here)?;
            Ok(if v.is_empty() { 0.0 } else { v.iter().copied().fold(f64::NEG_INFINITY, f64::max) })
        }
        "MIN" => {
            let v = gather(args, here)?;
            Ok(if v.is_empty() { 0.0 } else { v.iter().copied().fold(f64::INFINITY, f64::min) })
        }
        "PRODUCT" => {
            let v = gather(args, here)?;
            Ok(if v.is_empty() { 1.0 } else { v.iter().product() })
        }
        "ABS" => Ok(one(name, args, here)?.abs()),
        "INT" => Ok(one(name, args, here)?.floor()),
        "SIGN" => {
            let x = one(name, args, here)?;
            Ok(if x == 0.0 { 0.0 } else { x.signum() })
        }
        "ROUND" => match args {
            [a, b] => {
                let x = scalar(eval(a, here)?)?;
                let digits = scalar(eval(b, here)?)?.clamp(-15.0, 15.0).trunc();
                let scale = 10f64.powi(digits as i32);
                let scaled = x * scale;
                if !scaled.is_finite() {
                    // Too large to have a fractional part at this precision.
                    return finite(x);
                }
                finite(scaled.round() / scale)
            }
            _ => Err(CmdError::Failed("ROUND takes two arguments".into())),
        },
        "MOD" => match args {
            [a, b] => {
                let (x, y) = (scalar(eval(a, here)?)?, scalar(eval(b, here)?)?);
                if y == 0.0 {
                    return Err(CmdError::Failed("division by zero".into()));
                }
                // Computing the quotient first can round away the entire remainder.
                // The % operator follows the dividend's sign, MOD follows the divisor's.
                let remainder = x % y;
                Ok(if remainder == 0.0 {
                    0.0
                } else if remainder.is_sign_negative() != y.is_sign_negative() {
                    remainder + y
                } else {
                    remainder
                })
            }
            _ => Err(CmdError::Failed("MOD takes two arguments".into())),
        },
        _ => Err(CmdError::Failed(format!("unknown formula function `{name}`"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[&[&str]]) -> Table {
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1);
        let mut t = Table::new(rows.len(), cols, 468.0);
        for (r, row) in rows.iter().enumerate() {
            for (c, text) in row.iter().enumerate() {
                if let Some(cl) = t.rows.get_mut(r).and_then(|x| x.cells.get_mut(c)) {
                    cl.blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(text, Default::default()))];
                }
            }
        }
        t
    }

    fn ev(t: &Table, r: usize, c: usize, f: &str) -> Result<f64, CmdError> {
        evaluate(t, r, c, f)
    }

    #[test]
    fn sign_of_zero_is_zero() {
        let t = table(&[&["0", "5", "-5"]]);
        assert_eq!(ev(&t, 0, 0, "=SIGN(0)"), Ok(0.0));
        assert_eq!(ev(&t, 0, 0, "=SIGN(-0)"), Ok(0.0));
        assert_eq!(ev(&t, 0, 1, "=SIGN(A1)"), Ok(0.0), "a cell holding 0");
        assert_eq!(ev(&t, 0, 0, "=SIGN(5)"), Ok(1.0));
        assert_eq!(ev(&t, 0, 0, "=SIGN(-5)"), Ok(-1.0));
    }

    #[test]
    fn cell_references_count_from_one_and_from_a() {
        assert_eq!(cell_ref("A1"), Some((0, 0)));
        assert_eq!(cell_ref("B4"), Some((3, 1)));
        assert_eq!(cell_ref("AA2"), Some((1, 26)));
        assert_eq!(cell_ref("A0"), None);
        assert_eq!(cell_ref("1A"), None);
    }

    #[test]
    fn a_run_of_numbers_above_is_summed_after_skipping_cells_without_numbers() {
        // Observed in Word: the cells above are skipped while empty or text, then the numbers are
        // summed up to the next cell that holds none.
        let t = table(&[&["5"], &["x"], &["2"], &[""]]);
        assert_eq!(ev(&t, 3, 0, "=SUM(ABOVE)"), Ok(2.0), "text stops the run; the 5 above it is not counted");
        assert_eq!(ev(&t, 2, 0, "=SUM(ABOVE)"), Ok(5.0), "text directly above is skipped, so the run is the 5 above it");
        let t = table(&[&["5"], &[""], &[""], &[""]]);
        assert_eq!(ev(&t, 3, 0, "=SUM(ABOVE)"), Ok(5.0), "empty cells are skipped up to the 5");
        let t = table(&[&["5"], &["3"], &[""], &["9"], &[""]]);
        assert_eq!(ev(&t, 4, 0, "=SUM(ABOVE)"), Ok(9.0), "the run is the 9 alone: the blank cuts it off");
        let t = table(&[&["x"], &["5"], &[""]]);
        assert_eq!(ev(&t, 2, 0, "=SUM(ABOVE)"), Ok(5.0));
    }

    #[test]
    fn a_function_needs_its_arguments() {
        let t = table(&[&["1"], &[""]]);
        assert!(ev(&t, 1, 0, "=SUM()").is_err(), "empty parentheses are a syntax error, as in Word");
        assert!(ev(&t, 1, 0, "=SUM").is_err());
    }

    #[test]
    fn unknown_functions_are_errors_not_sums() {
        let t = table(&[&["1"], &["4"], &["7"], &[""]]);
        let err = ev(&t, 3, 0, "=MEDIAN(ABOVE)").err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err.contains("MEDIAN"), "{err}");
    }

    #[test]
    fn round_large_values_return_input() {
        let t = table(&[&["1", "2"], &["3", "4"], &["", ""]]);
        let big = format!("1{}", "0".repeat(300));
        assert_eq!(ev(&t, 2, 0, &format!("=ROUND({big},15)")), Ok(1e300));
        assert_eq!(ev(&t, 2, 0, &format!("=ROUND({big},2)")), Ok(1e300));
    }

    #[test]
    fn ranges_and_references_and_operators() {
        let t = table(&[&["1", "2"], &["3", "4"], &["", ""]]);
        assert_eq!(ev(&t, 2, 0, "=SUM(A1:B2)"), Ok(10.0));
        assert_eq!(ev(&t, 2, 1, "=A1*B2+1"), Ok(5.0));
        assert_eq!(ev(&t, 2, 0, "=(A1+A2)/2"), Ok(2.0));
        assert_eq!(ev(&t, 2, 0, "=2^3-(-1)"), Ok(9.0));
        assert_eq!(ev(&t, 2, 0, "=AVERAGE(A1:B2)"), Ok(2.5));
        assert_eq!(ev(&t, 2, 0, "=MAX(A1:B2)"), Ok(4.0));
        assert_eq!(ev(&t, 2, 0, "=ROUND(2.5, 0)"), Ok(3.0));
        assert_eq!(ev(&t, 2, 0, "=MOD(7, 3)"), Ok(1.0));
    }

    #[test]
    fn mod_keeps_the_remainder_when_the_quotient_loses_precision() {
        let t = table(&[&[""]]);
        // 2^60 is exactly representable and is one more than a multiple of three.
        assert_eq!(ev(&t, 0, 0, "=MOD(2^60,3)"), Ok(1.0));
        assert_eq!(ev(&t, 0, 0, "=MOD(-(2^60),3)"), Ok(2.0));
        assert_eq!(ev(&t, 0, 0, "=MOD(2^60,-3)"), Ok(-2.0));
        assert_eq!(ev(&t, 0, 0, "=MOD(-6,3)"), Ok(0.0));
        assert!(ev(&t, 0, 0, "=MOD(2,0)").is_err());
    }

    #[test]
    fn range_over_spanning_cells_counts_each_cell_once() {
        let mut t = table(&[&["50", "10"], &["", ""]]);
        t.rows[0].cells[0].props.span = 2;
        assert_eq!(t.cols(), 3);
        assert_eq!(ev(&t, 1, 0, "=SUM(A1:B1)"), Ok(50.0), "spanning cell A1:B1 is evaluated once");
        assert_eq!(ev(&t, 1, 0, "=COUNT(A1:B1)"), Ok(1.0), "spanning cell A1:B1 has count 1");
        assert_eq!(ev(&t, 1, 0, "=SUM(A1:C1)"), Ok(60.0), "spanning cell A1:B1 plus cell C1 = 60");
        assert_eq!(ev(&t, 1, 0, "=SUM(R1C1:R1C3)"), Ok(60.0), "row/column addresses use the same grid");
    }

    #[test]
    fn row_column_references_use_the_existing_cell_and_range_rules() {
        let t = table(&[&["2", "3", "11"], &["5", "7", "13"], &["", "", ""]]);
        assert_eq!(ev(&t, 2, 2, "=B1"), Ok(3.0));
        assert_eq!(ev(&t, 2, 2, "=r1c2"), Ok(3.0));
        assert_eq!(ev(&t, 2, 2, "=SUM(A1:B2)"), Ok(17.0));
        assert_eq!(ev(&t, 2, 2, "=SUM(R1C1:R2C2)"), Ok(17.0));
        assert_eq!(ev(&t, 2, 2, "=C1"), Ok(11.0));
        assert_eq!(ev(&t, 2, 2, "=SUM(ABOVE)"), Ok(24.0));
        for invalid in ["=R1C", "=RC2", "=R[1]C2", "=OtherTable R1C2", "=DEFINED(R0C1)", "=SUM(R1C1:R2C64)", "=R999999999999999999999C1"] {
            assert!(ev(&t, 2, 2, invalid).is_err(), "{invalid} must remain an error");
        }
    }

    #[test]
    fn updating_docx_table_formulas_keeps_row_column_instructions() {
        use serde_json::json;
        use wordcraft_doc::{Block, Document, InlineObject, Path, Pos, StoryRef};

        let mut doc = Document::from_text("After the table");
        let grid = table(&[&["2", "3", "11", "0"], &["5", "7", "13", "0"], &["", "", "", ""]]);
        doc.body.insert(0, std::sync::Arc::new(Block::Table(grid)));
        let fields = [("=r1c2", "3"), ("=B1", "3"), ("=SUM(R1C1:R2C2)", "17"), ("=SUM(A1:B2)", "17")];
        for (col, (instr, _)) in fields.iter().enumerate() {
            let at = Pos::new(StoryRef::Body, Path(vec![0, 2, col as u32, 0]), 0);
            let field =
                InlineObject::Field { instr: (*instr).into(), result: "stale".into(), locked: false, dirty: true, code: false, form: String::new() };
            doc.insert_object(&at, field, &Default::default()).unwrap();
        }
        let round_trip = |doc: &Document| {
            let bytes = crate::io::save_bytes("row-column-formulas.docx", doc).unwrap();
            crate::io::open_bytes("row-column-formulas.docx", &bytes).unwrap()
        };
        let mut session = crate::Session::new(round_trip(&doc));
        let assert_fields = |doc: &Document, updated: bool| {
            let table = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
            for (cell, (expected_instr, expected_value)) in table.rows[2].cells.iter().zip(fields) {
                let p = cell.blocks[0].as_para().unwrap();
                let [InlineObject::Field { instr, result, dirty, .. }] = p.objects.as_slice() else { panic!("expected a formula field") };
                assert_eq!(instr, expected_instr);
                assert_eq!(result, if updated { expected_value } else { "stale" });
                assert!(!updated || !dirty);
            }
        };
        assert_fields(&session.doc, false);
        session.run("references.updateFields", &json!({"all": true})).unwrap();
        assert_fields(&session.doc, true);
        assert_fields(&round_trip(&session.doc), true);
    }

    #[test]
    fn division_by_zero_and_bad_syntax_are_errors() {
        let t = table(&[&["1"], &["0"]]);
        assert!(ev(&t, 1, 0, "=A1/A2").is_err());
        assert!(ev(&t, 1, 0, "=SUM(A1").is_err());
        assert!(ev(&t, 1, 0, "=A1 A1").is_err());
        assert!(ev(&t, 1, 0, "=A1:").is_err());
        assert!(ev(&t, 1, 0, &format!("={}", "(".repeat(64))).is_err(), "deep nesting is refused");
    }

    #[test]
    fn the_legacy_number_fallback_checks_comma_grouping() {
        let en = Some("en-US");
        let de = Some("de-DE");
        for malformed in ["1,5", "190,00", "1,2,3", "1.234,50", "0,125", "1,2 34", "1,25e3", "1e1,5"] {
            assert_eq!(parse_number(malformed, en), None, "{malformed}");
        }
        assert_eq!(parse_number("1,234", en), Some(1234.0));
        assert_eq!(parse_number("1,234.50", de), Some(1234.5), "the valid point-decimal fallback");
        assert_eq!(parse_number("1,234e2", en), Some(123400.0), "valid grouping before an exponent");
        assert_eq!(parse_number("৳1,234", en), Some(1234.0), "legacy currency prefix");
        assert_eq!(parse_number("-৳1,234", en), Some(-1234.0), "a sign before the legacy currency prefix");
        assert_eq!(parse_number("1,23,456", Some("en-IN")), Some(123456.0), "lakh grouping");
        assert_eq!(parse_number("৳12,34,567.50", en), Some(1234567.5), "lakh grouping after the taka sign");
        assert_eq!(parse_number("1,2,345", en), None, "a lakh group needs two digits");
        assert_eq!(parse_number("1,5", de), Some(1.5));
        assert_eq!(parse_number("190,00", de), Some(190.0));
        assert_eq!(parse_number("1,234", de), Some(1.234));
    }

    #[test]
    fn numbers_read_currency_and_separators_but_not_letters() {
        assert_eq!(parse_number("$1,200", None), Some(1200.0));
        assert_eq!(parse_number("B/. 1,234.50", None), Some(1234.5), "the Panamanian balboa");
        assert_eq!(parse_number("1,234.50 B/.", None), Some(1234.5));
        assert_eq!(parse_number("(B/. 1,234.50)", None), Some(-1234.5), "an accounting negative");
        assert_eq!(parse_number("B/.1,234.50", None), None, "Word needs a space after the sign");
        assert_eq!(parse_number("1/.5", None), None, "a fraction is not a balboa amount");
        // The formula reads the cell in the document's language. With the document's default text
        // as es-PA and the editing language as pl-PL the choice is observable: `1,250.50` is a
        // number under es-PA and not under pl-PL (whose decimal separator is `,`).
        let balboa = table(&[&["B/. 1,234.50"], &["(B/. 1,234.50)"], &[""]]);
        let mut doc = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut doc.styles).default_chr.lang = Some("es-PA".into());
        assert_eq!(
            evaluate_with(&balboa, Some(&doc), Some("pl-PL"), 2, 0, "=SUM(ABOVE)"),
            Ok(0.0),
            "a balboa cell sums in the document's language, and its negative in parentheses cancels it",
        );
        assert_eq!(evaluate_with(&balboa, Some(&doc), Some("pl-PL"), 2, 0, "=COUNT(ABOVE)"), Ok(2.0), "both balboa cells are numbers",);
        // And the other way around: a balboa cell written with Polish separators is read only when
        // the document language reaches the parser, not when it falls back to English.
        let mut polish = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut polish.styles).default_chr.lang = Some("pl-PL".into());
        let balboa_pl = table(&[&["B/. 1 250,50"], &[""]]);
        assert_eq!(
            evaluate_with(&balboa_pl, Some(&polish), Some("en-US"), 1, 0, "=SUM(ABOVE)"),
            Ok(1250.5),
            "the cell's language selects the separators; English does not read `1 250,50`",
        );
        assert_eq!(parse_number(" 12% ", None), Some(12.0));
        assert_eq!(parse_number("(5)", None), Some(-5.0));
        assert_eq!(parse_number("x9", None), None);
        assert_eq!(parse_number("1a", None), None);
        assert_eq!(parse_number("inf", None), None);
        assert_eq!(parse_number("", None), None);
        assert_eq!(parse_number("3,50", Some("pl-PL")), Some(3.5));
    }

    #[test]
    fn comparisons_give_one_or_zero_and_do_not_chain() {
        let t = table(&[&["5"], &["3"]]);
        assert_eq!(ev(&t, 1, 0, "=A1>A2"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=A1<=A2"), Ok(0.0));
        assert_eq!(ev(&t, 1, 0, "=A1<>A2"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=A2>=3"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=A1=5"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=A1<A2<1"), Err(CmdError::Failed("syntax error: unexpected text after the formula".into())));
    }

    #[test]
    fn if_and_or_not_and_the_truth_values() {
        let t = table(&[&["5", "x"], &["3", ""]]);
        assert_eq!(ev(&t, 1, 0, "=IF(A1>A2, 10, 20)"), Ok(10.0));
        assert_eq!(ev(&t, 1, 0, "=IF(A1<A2, 10, 20)"), Ok(20.0));
        assert_eq!(ev(&t, 1, 0, "=IF(A1>A2, 1, B1+1)"), Ok(1.0), "the branch not taken is not worked out");
        assert!(ev(&t, 1, 0, "=IF(A1<A2, 1, B1+1)").is_err(), "the branch taken is");
        assert_eq!(ev(&t, 1, 0, "=AND(A1>1, A2>1)"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=AND(A1>1, A2>4)"), Ok(0.0));
        assert_eq!(ev(&t, 1, 0, "=OR(A1<1, A2>1)"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=OR(A1<1, A2<1)"), Ok(0.0));
        assert_eq!(ev(&t, 1, 0, "=NOT(A1<1)"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=TRUE"), Ok(1.0));
        assert_eq!(ev(&t, 1, 0, "=FALSE()"), Ok(0.0));
        assert!(ev(&t, 1, 0, "=TRUE(1)").is_err());
        assert!(ev(&t, 1, 0, "=IF(A1>A2, 1)").is_err(), "IF takes its three arguments");
        assert!(ev(&t, 1, 0, "=AND()").is_err());
    }

    #[test]
    fn defined_rejects_overflow_before_choosing_an_if_branch() {
        let t = table(&[&[""]]);
        assert_eq!(ev(&t, 0, 0, "=DEFINED(10^200 * 10^200)"), Ok(0.0));
        assert_eq!(ev(&t, 0, 0, "=IF(DEFINED(PRODUCT(10^200,10^200)),1,7)"), Ok(7.0));
        assert_eq!(ev(&t, 0, 0, "=DEFINED(10^100 * 10^100)"), Ok(1.0));
    }

    #[test]
    fn defined_says_whether_a_cell_holds_a_value() {
        let t = table(&[&["5", "x", ""]]);
        assert_eq!(ev(&t, 0, 0, "=DEFINED(A1)"), Ok(1.0));
        assert_eq!(ev(&t, 0, 0, "=DEFINED(B1)"), Ok(0.0), "text isn't a value");
        assert_eq!(ev(&t, 0, 0, "=DEFINED(C1)"), Ok(0.0), "an empty cell isn't");
        assert_eq!(ev(&t, 0, 0, "=IF(DEFINED(C1), C1, 7)"), Ok(7.0));
    }

    // Original synthetic table created with WordCraft's document model.
    fn bookmarked_cells(number: &str) -> Document {
        let mut doc = Document::from_text("After the table");
        let table = table(&[&[number, "estimate", "", "", "", "", ""]]);
        doc.body.insert(0, std::sync::Arc::new(wordcraft_doc::Block::Table(table)));
        for (col, name) in [(0, "gross_Income"), (1, "estimate_text")] {
            let path = Path(vec![0, 0, col, 0]);
            let end = doc.para(StoryRef::Body, &path).unwrap().len();
            let at_end = Pos::new(StoryRef::Body, path.clone(), end);
            doc.insert_object(&at_end, InlineObject::BookmarkEnd { name: name.into() }, &Default::default()).unwrap();
            let at_start = Pos::new(StoryRef::Body, path, 0);
            doc.insert_object(&at_start, InlineObject::BookmarkStart { name: name.into() }, &Default::default()).unwrap();
        }
        doc
    }

    #[test]
    fn table_formula_bookmarks_use_the_numeric_scalar_and_its_locale() {
        let mut doc = bookmarked_cells("3,50");
        let t = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
        assert!(evaluate_with(t, Some(&doc), Some("pl-PL"), 0, 2, "=gross_income*2").is_err());
        assert!(evaluate_with(t, Some(&doc), Some("pl-PL"), 0, 2, "=A1*2").is_err());

        // A new document has an English default. Clear it here to exercise the Polish fallback.
        std::sync::Arc::make_mut(&mut doc.styles).default_chr.lang = None;
        let t = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
        let eval = |f| evaluate_with(t, Some(&doc), Some("pl-PL"), 0, 2, f);
        assert_eq!(eval("=gross_income*2"), Ok(7.0));
        assert_eq!(eval("=DEFINED(gross_Income)"), Ok(1.0));
        assert_eq!(eval("=DEFINED(missing_name)"), Ok(0.0));
        assert_eq!(eval("=DEFINED(estimate_text)"), Ok(0.0));
        assert!(eval("=estimate_text+1").is_err());
        assert!(eval("=SUM(gross_income:B1)").is_err(), "bookmark operands do not denote ranges");
        assert_eq!(eval("=SUM(A1:B1)"), Ok(3.5));
        assert_eq!(evaluate_with(t, Some(&doc), Some("pl-PL"), 0, 0, "=DEFINED(gross_income)"), Ok(0.0));
    }

    #[test]
    fn bookmarked_cell_number_can_have_paragraph_breaks_around_it() {
        use wordcraft_doc::{CharProps, Paragraph, para_block};

        let mut doc = bookmarked_cells("");
        let path = Path(vec![0, 0, 0, 0]);
        let mut first = Paragraph::with_text("Outside", Default::default());
        let mut last = Paragraph::with_text("Also outside", Default::default());
        first.insert_object(first.len(), InlineObject::BookmarkStart { name: "Amount".into() }, &Default::default()).unwrap();
        last.insert_object(0, InlineObject::BookmarkEnd { name: "Amount".into() }, &Default::default()).unwrap();
        let value = Paragraph::with_text("3,50", CharProps { lang: Some("pl-PL".into()), ..Default::default() });
        *doc.container_mut(StoryRef::Body, &path).unwrap() = vec![para_block(first), para_block(value), para_block(last)];
        let eval = |doc: &Document, formula| {
            let t = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
            evaluate_with(t, Some(doc), Some("en-US"), 0, 2, formula)
        };
        assert_eq!(eval(&doc, "=DEFINED(amount)"), Ok(1.0));
        assert_eq!(eval(&doc, "=amount*2"), Ok(7.0));

        let blocks = doc.container_mut(StoryRef::Body, &path).unwrap();
        let end = blocks.pop().unwrap();
        let adjacent = Path(vec![0, 0, 1, 0]);
        doc.container_mut(StoryRef::Body, &adjacent).unwrap().push(end);
        assert_eq!(eval(&doc, "=DEFINED(amount)"), Ok(0.0), "the end is in another cell");
        let end = doc.container_mut(StoryRef::Body, &adjacent).unwrap().pop().unwrap();
        let blocks = doc.container_mut(StoryRef::Body, &path).unwrap();
        blocks.push(para_block(Paragraph::with_text("8", Default::default())));
        blocks.push(end);
        assert_eq!(eval(&doc, "=DEFINED(amount)"), Ok(0.0), "two numbers are not a scalar");
    }

    #[test]
    fn table_formula_bookmarks_take_language_from_the_marked_run() {
        let mut doc = bookmarked_cells("3,50");
        let path = Path(vec![0, 0, 0, 0]);
        let para = doc.para_mut(StoryRef::Body, &path).unwrap();
        let start = wordcraft_doc::para::OBJ.len_utf8();
        let end = start + "3,50".len();
        assert_eq!(para.text.get(start..end), Some("3,50"));
        para.format(start, end, &|props| props.lang = Some("pl-PL".into())).unwrap();

        let from = Pos::new(StoryRef::Body, path.clone(), start);
        let to = Pos::new(StoryRef::Body, path.clone(), end);
        assert_eq!(doc.copy_range(&from, &to).plain_text(), "3,50");
        let para = doc.para(StoryRef::Body, &path).unwrap();
        assert_eq!(crate::cmd::para_lang(&doc, para).as_deref(), Some("en-US"), "the leading marker uses the document default");
        let t = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(evaluate_with(t, Some(&doc), Some("en-US"), 0, 2, "=gross_income*2"), Ok(7.0));
    }

    #[test]
    fn table_formula_bookmarks_ignore_invisible_markers_for_operand_language() {
        use serde_json::json;
        use wordcraft_doc::para::OBJ;
        use wordcraft_doc::{CharProps, Style, StyleKind};

        for (text, use_field) in [(" 3,50", false), ("", true)] {
            let mut doc = bookmarked_cells(text);
            std::sync::Arc::make_mut(&mut doc.styles).upsert(Style {
                id: "PolishOperand".into(),
                name: "Polish operand".into(),
                kind: StyleKind::Character,
                chr: CharProps { lang: Some("pl-PL".into()), ..Default::default() },
                ..Default::default()
            });

            let start = Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), OBJ.len_utf8());
            let props = CharProps { style: Some("PolishOperand".into()), ..Default::default() };
            let end = if use_field {
                let field =
                    InlineObject::Field { instr: "=7/2".into(), result: "3,50".into(), locked: true, dirty: false, code: false, form: String::new() };
                doc.insert_object(&start, field, &props).unwrap()
            } else {
                let end = Pos { off: start.off + text.len(), ..start.clone() };
                let para = doc.para_mut(StoryRef::Body, &start.path).unwrap();
                para.format(start.off + 1, end.off, &|p| p.style.clone_from(&props.style)).unwrap();
                end
            };
            doc.insert_object(&end, InlineObject::BookmarkEnd { name: "Inner".into() }, &CharProps::default()).unwrap();
            doc.insert_object(&start, InlineObject::BookmarkStart { name: "Inner".into() }, &CharProps::default()).unwrap();

            let end = Pos { off: end.off + 2 * OBJ.len_utf8(), ..end };
            let marked = doc.copy_range(&start, &end);
            assert_eq!(marked.plain_text(), if use_field { "3,50" } else { text });
            let para = marked.blocks[0].as_para().unwrap();
            assert_eq!(crate::cmd::para_lang(&doc, para).as_deref(), Some("en-US"), "the inner marker uses the document default");

            let mut session = crate::Session::new(doc);
            for (col, formula, expected) in [(2, "=gross_income*2", "7"), (3, "=DEFINED(gross_income)", "1")] {
                session.sel = crate::Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, col, 0]), 0));
                assert_eq!(session.run("table.formula", &json!({ "formula": formula })).unwrap()["result"], expected);
            }
        }
    }

    #[test]
    fn updating_docx_table_formulas_reads_bookmark_operands() {
        use serde_json::json;

        let mut doc = bookmarked_cells("27");
        let fields = [
            ("=DEFINED(gross_income)", "1"),
            ("=DEFINED(missing_name)", "0"),
            ("=DEFINED(estimate_text)", "0"),
            ("=ROUND(GROSS_INCOME,0)*2", "54"),
            ("=A1+1", "28"),
        ];
        for (i, (instr, _)) in fields.iter().enumerate() {
            let path = Path(vec![0, 0, (i + 2) as u32, 0]);
            doc.insert_object(
                &Pos::new(StoryRef::Body, path, 0),
                InlineObject::Field { instr: (*instr).into(), result: "stale".into(), locked: false, dirty: true, code: false, form: String::new() },
                &Default::default(),
            )
            .unwrap();
        }

        let round_trip = |doc: &Document| {
            let bytes = crate::io::save_bytes("bookmark-formulas.docx", doc).unwrap();
            crate::io::open_bytes("bookmark-formulas.docx", &bytes).unwrap()
        };
        let mut session = crate::Session::new(round_trip(&doc));
        let assert_fields = |doc: &Document, updated: bool| {
            let table = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
            for (cell, (expected_instr, expected_result)) in table.rows[0].cells[2..].iter().zip(fields) {
                let p = cell.blocks[0].as_para().unwrap();
                let [InlineObject::Field { instr, result, dirty, .. }] = p.objects.as_slice() else { panic!("expected a single formula field") };
                assert_eq!(instr, expected_instr);
                if updated {
                    assert_eq!(result, expected_result, "{instr}");
                    assert!(!dirty, "{instr}");
                } else {
                    assert_eq!(result, "stale", "{instr}");
                }
            }
        };
        assert_fields(&session.doc, false);
        session.run("references.updateFields", &json!({"all": true})).unwrap();
        assert_fields(&session.doc, true);
        assert_fields(&round_trip(&session.doc), true);
    }

    #[test]
    fn updating_header_table_formulas_uses_the_fields_story() {
        use serde_json::json;

        let mut doc = bookmarked_cells("27");
        let header_table = std::sync::Arc::new(wordcraft_doc::Block::Table(table(&[&["", "", ""]])));
        let header = doc.add_part(wordcraft_doc::PartKind::Header, vec![header_table]);
        doc.last_section.headers.default = Some(header);
        let header = StoryRef::Part(header);
        let cell_path = |col| Path(vec![0, 0, col, 0]);
        let mut session = crate::Session::new(doc);

        // Header A1 and the body bookmark occupy the same path in different stories.
        session.sel = crate::Selection::caret(Pos::new(header, cell_path(0), 0));
        let defined = json!({"formula": "=DEFINED(gross_income)"});
        assert_eq!(session.run("table.formula", &defined).unwrap()["result"], "1");

        let controls = [
            (header, 1, "=A1+1", "stale", "2", false),
            (header, 2, "=A1+1", "locked result", "locked result", true),
            (StoryRef::Body, 0, "=DEFINED(gross_income)", "stale", "0", false),
            (StoryRef::Body, 2, "=gross_income+1", "stale", "28", false),
        ];
        for (story, col, instr, initial, _, locked) in controls {
            let path = cell_path(col);
            let off = session.doc.para(story, &path).unwrap().len();
            let field = InlineObject::Field { instr: instr.into(), result: initial.into(), locked, dirty: true, code: false, form: String::new() };
            session.doc.insert_object(&Pos::new(story, path, off), field, &Default::default()).unwrap();
        }

        session.run("references.updateFields", &json!({"all": true})).unwrap();
        let assert_field = |story, col, expected, expected_dirty| {
            let para = session.doc.para(story, &cell_path(col)).unwrap();
            let Some(InlineObject::Field { result, dirty, .. }) = para.objects.last() else { panic!("expected a formula field") };
            assert_eq!(result, expected);
            assert_eq!(*dirty, expected_dirty);
        };
        assert_field(header, 0, "1", false);
        for (story, col, _, _, expected, locked) in controls {
            assert_field(story, col, expected, locked);
        }
    }

    #[test]
    fn a_numeric_picture_formats_the_result() {
        assert_eq!(format_picture(1234.5, "#,##0.00"), "1,234.50");
        assert_eq!(format_picture(0.256, "0%"), "26%");
        assert_eq!(format_picture(2.0, "#.##"), "2");
        assert_eq!(format_picture(0.05, "0.0"), "0.1", "halves round away from zero");
        assert_eq!(format_picture(-5.0, "$#,##0"), "-$5", "one section: a minus in front");
        assert_eq!(format_picture(-5.0, "$#,##0.00;($#,##0.00)"), "($5.00)", "the second section is the negative form");
        assert_eq!(format_picture(0.0, "0.00;-;zero"), "zero");
        assert_eq!(format_picture(7.0, "000"), "007");
        assert_eq!(format_picture(-0.001, "0.00"), "0.00", "a rounded zero has no sign");
    }

    /// ECMA-376 Part 1 §17.16.4.2 and its examples.
    #[test]
    fn a_numeric_picture_reads_its_sign_items() {
        assert_eq!(format_picture(-10.0, "-##"), "-10", "a minus item shows the minus");
        assert_eq!(format_picture(80.0, "-##"), " 80", "and a space for a positive result");
        assert_eq!(format_picture(0.0, "-0"), " 0", "or zero");
        assert_eq!(format_picture(10.0, "+##"), "+10", "a plus item shows the plus");
        assert_eq!(format_picture(-10.0, "+##"), "-10", "or the minus");
        assert_eq!(format_picture(0.0, "+0"), " 0", "and a space for zero");
        assert_eq!(format_picture(-0.001, "+0.00"), " 0.00", "a rounded zero is zero");
        assert_eq!(format_picture(-5.0, "$-0"), "$-5", "the sign stands where the item is");
        assert_eq!(format_picture(-5.0, "0;(-0)"), "(-5)", "a minus in the negative section is text");
    }

    #[test]
    fn a_numeric_picture_shows_quoted_text_without_its_quotes() {
        assert_eq!(format_picture(3.975, "##0.00 'is the sales tax'"), "3.98 is the sales tax");
        assert_eq!(format_picture(12.0, "'Item 0' 0"), "Item 0 12", "digits in quotes are text");
        assert_eq!(format_picture(0.5, "0.0 '% done'"), "0.5 % done", "a % in quotes doesn't multiply");
        assert_eq!(format_picture(3.0, "'-+' 0"), "-+ 3", "signs in quotes are text");
        assert_eq!(format_picture(-3.0, "0 'a;b';(0)"), "(3)", "a ; in quotes doesn't split sections");
        assert_eq!(format_picture(4.0, "0 'open"), "4 open", "an unclosed quote runs to the end");
        let t = table(&[&["26.5"], &[""]]);
        let shown = evaluate_field(&t, 1, 0, "=A1*15/100 \\#\"$#,##0.00 'is the sales tax'\"");
        assert_eq!(shown, Ok("$3.98 is the sales tax".to_string()));
    }

    #[test]
    fn a_numeric_picture_x_drops_digits_on_its_left_and_rounds_at_its_place() {
        assert_eq!(format_picture(222_492.0, "x##"), "492", "111053 + 111439");
        assert_eq!(format_picture(0.125, "0.00x"), "0.125", "1/8");
        assert_eq!(format_picture(0.75, ".x"), ".8", "3/4");
        assert_eq!(format_picture(1_234_567.0, "x,##0"), "4,567");
        assert_eq!(format_picture(5.0, "Tax $0.00"), "Tax $5.00", "an x in a word is text");
        assert_eq!(format_picture(1234.0, "x"), "4", "an x on its own is a placeholder");
        assert_eq!(format_picture(1234.0, "$x"), "$4");
        assert_eq!(format_picture(1234.0, "000x"), "4", "zeros on the left of x don't pad what it drops");
        assert_eq!(format_picture(5.0, "000x"), "5");
        assert_eq!(format_picture(5.0, "x00"), "05", "zeros on the right of x still pad");
        assert_eq!(format_picture(1234.0, "Max"), "Max", "an x ending a word is text");
    }

    #[test]
    fn a_period_after_a_letter_is_text_not_the_decimal_point() {
        assert_eq!(format_picture(1234.5, "Rs.#,##0.00"), "Rs.1,234.50");
        assert_eq!(format_picture(-1234.5, "Rs.#,##0.00"), "-Rs.1,234.50");
        assert_eq!(format_picture(5.0, "No.0"), "No.5");
        assert_eq!(format_picture(0.5, ".00"), ".50", "a period at the start still starts the number");
        assert_eq!(format_picture(0.75, "$.x"), "$.8", "and one after a sign of currency");
    }

    #[test]
    fn a_field_switch_picks_the_picture_and_the_formula_stays_apart_from_it() {
        let t = table(&[&["1234.5"], &[""]]);
        assert_eq!(split_switch("=A1 \\# \"0.00\""), ("=A1", Some("\\# \"0.00\"")));
        assert_eq!(split_switch("=A1"), ("=A1", None));
        let shown = |f: &str| evaluate_field(&t, 1, 0, f).unwrap_or_else(|e| panic!("{f}: {e}"));
        assert_eq!(shown("=A1 \\# \"#,##0.00\""), "1,234.50");
        assert_eq!(shown("=A1"), "1234.50");
        assert_eq!(shown("=A1 \\# 0"), "1235", "a bare picture word");
        assert_eq!(shown(r"=A1 \#0.0"), "1234.5", "a bare picture attached to its switch");
        assert_eq!(shown(r#"=A1 \#"0.0""#), "1234.5", "a quoted picture attached to its switch");
        assert_eq!(shown("=A1 \\# \"\""), "1234.50", "an empty picture is none");
    }

    #[test]
    fn a_format_switch_writes_the_result_as_text_and_sets_its_capitals() {
        let t = table(&[&["790"], &["1.5"], &[""]]);
        assert_eq!(split_switch("=A1 \\* Caps \\# 0"), ("=A1", Some("\\* Caps \\# 0")));
        let shown = |f: &str| evaluate_field(&t, 2, 0, f).unwrap_or_else(|e| panic!("{f}: {e}"));
        assert_eq!(shown("=A1 \\* CardText"), "seven hundred ninety");
        assert_eq!(shown("=A1 \\* CardText \\* Caps"), "Seven Hundred Ninety");
        assert_eq!(shown("=A1 \\* OrdText \\* FirstCap"), "Seven hundred ninetieth");
        assert_eq!(shown("=A1 \\* roman"), "dccxc");
        assert_eq!(shown("=A1 \\* MERGEFORMAT"), "790", "a switch that formats nothing");
        assert_eq!(shown("=A1 \\# \"#,##0.00\" \\* MERGEFORMAT"), "790.00");
        assert_eq!(shown("=A1 \\* MERGEFORMAT \\# 0.0"), "790.0", "a picture after a format switch");
        assert_eq!(shown("=A1 \\# \"0 \\* CardText items\""), "790 \\* CardText items", "a switch inside the picture is text");
        assert_eq!(shown("=A2 \\* CardText"), "1.50", "a fraction keeps its digits");
        assert_eq!(shown("=A1-800 \\* CardText"), "-10", "a negative number keeps its digits");
        assert_eq!(shown("=A1*1266 \\* CardText"), "1000140", "a number past CardText keeps its digits");
        assert_eq!(shown("=A1*1266 \\* OrdText \\* Upper"), "1000140");
        assert_eq!(shown("=A1*64 \\* roman"), "50560", "a number past roman keeps its digits");
        assert_eq!(shown("=A1-790 \\* roman"), "0", "roman has no zero");
        assert_eq!(shown("=A1 \\* alphabetic"), "790", "a number past alphabetic keeps its digits");
    }

    #[test]
    fn dollar_text_and_hex_switches_write_the_result() {
        let t = table(&[&["9.20", "5.35"], &["458", "-1"], &["", ""]]);
        let shown = |f: &str| evaluate_field(&t, 2, 0, f).unwrap_or_else(|e| panic!("{f}: {e}"));
        assert_eq!(shown("= 9.20 + 5.35 \\* DollarText \\* Upper"), "FOURTEEN AND 55/100");
        assert_eq!(shown("=A1+B1 \\* DollarText"), "fourteen and 55/100");
        assert_eq!(shown("=A2 \\* DollarText \\* FirstCap"), "Four hundred fifty-eight and 00/100");
        assert_eq!(shown("=0.999 \\* DollarText"), "one and 00/100");
        assert_eq!(shown("=A2 \\* Hex"), "1CA");
        assert_eq!(shown("=A2 \\* Hex \\* Lower"), "1ca");
        assert_eq!(shown("=A2*0 \\* Hex"), "0");
        assert_eq!(shown("=B2 \\* DollarText"), shown("=B2"), "a negative number keeps its digits");
        assert_eq!(shown("=B2 \\* Hex"), shown("=B2"));
        assert_eq!(shown("=A2/4 \\* Hex"), shown("=A2/4"), "a fraction keeps its digits");
        assert_eq!(shown("=A2*2200 \\* DollarText"), shown("=A2*2200"), "a number past DollarText keeps its digits");
        assert_eq!(shown("=A2 \\* ArabicDash"), "- 458 -");
    }

    #[test]
    fn a_huge_range_over_a_small_table_reads_only_the_table() {
        let t = table(&[&["1", "2", "3"], &["4", "5", "6"], &["", "", ""]]);
        // Forty ranges reaching to the last possible row and column would be about 80 million
        // grid positions; clamped to the table they are 6 numbers each, well inside the budget.
        let f = format!("=SUM({})", ["A1:BK32767"; 40].join(","));
        assert!(f.len() <= MAX_FORMULA);
        assert_eq!(ev(&t, 2, 0, &f).unwrap(), 21.0 * 40.0);
    }

    #[test]
    fn repeated_reads_charge_the_size_of_the_cell() {
        let t = table(&[&[&"x".repeat(2 * 1024 * 1024), ""]]);
        assert_eq!(ev(&t, 0, 1, "=SUM(LEFT)"), Ok(0.0));
        let repeated = format!("=SUM({})", ["A1:A1"; 50].join(","));
        assert_eq!(ev(&t, 0, 1, &repeated), Err(CmdError::Failed("Formula too complex".into())));
    }

    #[test]
    fn output_language_lookup_charges_stored_field_results() {
        let mut doc = Document::from_text("After");
        doc.body.insert(0, std::sync::Arc::new(wordcraft_doc::Block::Table(table(&[&["", ""]]))));
        let pos = Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0);
        let field =
            InlineObject::Field { instr: "TITLE".into(), result: "x".repeat(8192), locked: true, dirty: false, code: false, form: String::new() };
        doc.insert_object(&pos, field, &Default::default()).unwrap();
        let t = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
        let pass = FormulaPass::default();
        pass.visit(MAX_CELL_VISITS - 4).unwrap();
        assert_eq!(evaluate_field_in(t, Some(&doc), None, 0, 1, "=1", &pass), Err(CmdError::Failed("Formula too complex".into())));
        assert_eq!(evaluate_field_with(t, Some(&doc), None, 0, 1, "=1"), Ok("1".into()));
    }

    fn doc_with_field_in_first_cell(result: String) -> Document {
        let mut doc = Document::from_text("After");
        doc.body.insert(0, std::sync::Arc::new(wordcraft_doc::Block::Table(table(&[&["", ""]]))));
        let pos = Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0);
        let field = InlineObject::Field { instr: "TITLE".into(), result, locked: true, dirty: false, code: false, form: String::new() };
        doc.insert_object(&pos, field, &Default::default()).unwrap();
        doc
    }

    #[test]
    fn output_language_lookup_charges_only_the_paragraphs_it_examines() {
        let doc = Document::from_text("x");
        let mut cell = Cell::with_text("Hello");
        cell.blocks.push(wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&"x".repeat(1024 * 1024), Default::default())));
        let pass = FormulaPass::default();
        // Charging the whole cell would cost 1,024 units each time and exceed the limit.
        for _ in 0..200 {
            pass.lookup_cell_lang(&doc, &cell).unwrap();
        }
        // A blank paragraph the lookup has to pass is still charged.
        let mut blank_first = Cell::with_text(&" ".repeat(1024 * 1024));
        blank_first.blocks.push(wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("x", Default::default())));
        assert_eq!(
            (0..200).try_for_each(|_| pass.lookup_cell_lang(&doc, &blank_first).map(drop)),
            Err(CmdError::Failed("Formula too complex".into()))
        );
    }

    #[test]
    fn a_field_result_at_the_parsing_limit_is_read() {
        let at_limit = format!("{}1", " ".repeat(1023));
        let doc = doc_with_field_in_first_cell(at_limit);
        let t = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(evaluate_field_with(t, Some(&doc), None, 0, 1, "=SUM(A1:A1)"), Ok("1".into()));
        let past = doc_with_field_in_first_cell(format!("{}1", " ".repeat(1024)));
        let t = past.table(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(evaluate_field_with(t, Some(&past), None, 0, 1, "=SUM(A1:A1)"), Ok("0".into()));
    }

    #[test]
    fn updating_fields_shares_the_formula_budget_across_stories() {
        use wordcraft_doc::{Block, PartKind};

        let mut grid = Table::new(26, 50, 468.0);
        grid.rows[0].cells[0] = Cell::with_text("1");
        let mut doc = Document::from_text("After");
        doc.body.insert(0, std::sync::Arc::new(Block::Table(grid.clone())));
        let header = StoryRef::Part(doc.add_part(PartKind::Header, vec![std::sync::Arc::new(Block::Table(grid))]));
        // Either field can read 62,500 cells alone. Together they exceed one update's limit.
        let sum = format!("SUM({})", ["A1:AX25"; 50].join(","));
        let path = Path(vec![0, 25, 0, 0]);
        for (story, instr) in [(StoryRef::Body, format!("={sum}")), (header, format!(r"=IF(DEFINED({sum}),1,7) \# 0"))] {
            let field = InlineObject::Field { instr, result: "stale".into(), locked: false, dirty: true, code: false, form: String::new() };
            doc.insert_object(&Pos::new(story, path.clone(), 0), field, &Default::default()).unwrap();
        }
        let mut s = crate::Session::new(doc);
        for _ in 0..2 {
            s.run("references.updateFields", &serde_json::json!({"all":true})).unwrap();
            for (story, expected) in [(StoryRef::Body, "50"), (header, "!Formula too complex")] {
                let p = s.doc.para(story, &path).unwrap();
                assert_eq!(p.objects[0].plain_text(), expected);
            }
        }
    }

    #[test]
    fn an_evaluation_past_the_cell_budget_is_an_error() {
        let mut t = Table::new(1000, 10, 468.0);
        t.rows[0].cells[0] = Cell::with_text("1");
        // Each range reads 10,000 cells, so eleven of them go past the 100,000-cell budget.
        let ok = format!("=SUM({})", ["A1:J1000"; 10].join(","));
        assert_eq!(ev(&t, 0, 1, &ok).unwrap(), 10.0);
        let too_much = format!("=SUM({})", ["A1:J1000"; 11].join(","));
        let err = ev(&t, 0, 1, &too_much).unwrap_err();
        assert_eq!(err, CmdError::Failed("Formula too complex".into()));
        assert_eq!(evaluate_field(&t, 0, 1, &too_much).unwrap_err().to_string(), "Formula too complex");
    }

    #[test]
    fn deep_power_and_sign_chains_are_rejected() {
        let t = table(&[&["1"]]);
        assert_eq!(ev(&t, 0, 0, "=2^3^2").unwrap(), 512.0);
        assert_eq!(ev(&t, 0, 0, "=-+-+2").unwrap(), 2.0);
        for f in [format!("={}1", "1^".repeat(40)), format!("={}1", "+".repeat(40)), format!("={}1", "-+".repeat(20))] {
            let err = ev(&t, 0, 0, &f).unwrap_err();
            assert!(err.to_string().contains("nested too deeply"), "{f}: {err}");
        }
    }
}
