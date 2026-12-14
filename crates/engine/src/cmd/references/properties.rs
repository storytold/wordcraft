use super::{FieldCode, InlineObject, NumFormat, Pos};

/// The summary property a TITLE, SUBJECT, AUTHOR, KEYWORDS or COMMENTS field shows.
pub(super) fn summary_property<'a>(core: &'a wordcraft_doc::CoreProps, field: &str) -> &'a str {
    match field {
        "TITLE" => &core.title,
        "SUBJECT" => &core.subject,
        "AUTHOR" => &core.creator,
        "KEYWORDS" => &core.keywords,
        "COMMENTS" => &core.description,
        _ => "",
    }
}

pub(super) fn set_summary_property(core: &mut wordcraft_doc::CoreProps, field: &str, value: String) {
    match field {
        "TITLE" => core.title = value,
        "SUBJECT" => core.subject = value,
        "AUTHOR" => core.creator = value,
        "KEYWORDS" => core.keywords = value,
        "COMMENTS" => core.description = value,
        _ => {}
    }
}

/// The new value a summary-property field gives its property: the argument after the field's
/// name (`SUBJECT "Quarterly report"`, or one word without quotes: `SUBJECT Draft`), at most 255
/// characters as Word allows.
pub(super) fn new_property_value(instr: &str) -> Option<String> {
    FieldCode::parse(instr).args.first().map(|a| a.chars().take(255).collect())
}

/// A count (NUMWORDS, NUMCHARS, REVNUM) in the field's `\*` number format, digits without one or
/// when the format does not cover the count (see [`super::table_formula::number_format_covers`]),
/// with the field's capitalization switches.
pub(super) fn count_text(instr: &str, n: usize) -> String {
    let fmt = wordcraft_layout::fields::format_switch(instr)
        .filter(|f| crate::cmd::table_formula::number_format_covers(*f, n as f64))
        .unwrap_or(NumFormat::Decimal);
    wordcraft_layout::fields::field_number(instr, fmt, u32::try_from(n).unwrap_or(u32::MAX))
}

/// A field's computed text with its capitalization switches (`\* Upper`, `\* Lower`, `\* Caps`,
/// `\* FirstCap`) applied in order.
pub(super) fn text_result(instr: &str, text: String) -> String {
    wordcraft_layout::fields::apply_case_switch(instr, text)
}

/// What Word's F9 shows for an `IF` whose operator isn't one it knows (`IF 1=1 …` reads `1=1` as
/// the first expression).
pub const IF_UNKNOWN_OP: &str = "Error! Unknown op code for conditional.";

/// What an `IF` field shows when updated (ECMA-376 §17.16.5.30), as measured in Word for Windows:
/// `IF expression1 operator expression2 "true text" "false text"`, the operator one of `=`, `<>`,
/// `<`, `>`, `<=`, `>=` standing apart. Two unquoted numbers compare as numbers (`2 > 10` is
/// false, `1,000 = 1000` true); anything else as text, case-sensitively for `=` and `<>`, and in
/// word order otherwise, lowercase before uppercase (`"apple" < "banana"`, `"z" < "Z"`); with
/// `=` and `<>` the second expression may hold `?` (any one character) and `*` (any run). A
/// missing text is empty. `None` for a code holding a field written out in braces
/// (`IF { PAGE } = 1 …`, as mail merge rules are), which isn't evaluated here: it keeps its
/// result.
///
/// A field nested in a code read from DOCX is flattened into its result, which shifts the words
/// when that is empty or has several. So a code also keeps its result when it doesn't read as an
/// `IF` (fewer than three expressions, more than two texts, a word where the operator should be),
/// when doubled blanks show that a word may be missing, and, unless it compares two numbers, when
/// the two texts aren't there or an unquoted word follows an unquoted second expression.
///
/// An unquoted word that names a bookmark stands for its text in the two expressions, not in the
/// result texts; `named` says what each is.
pub(super) fn if_result(instr: &str, named: impl Fn(&str) -> IfName) -> Option<String> {
    let words = if_words(instr)?;
    if words.iter().any(|(w, quoted)| !quoted && w.contains(['{', '}'])) {
        return None;
    }
    let [left, op, right, rest @ ..] = words.as_slice() else { return None };
    if rest.len() > 2 {
        return None;
    }
    if !matches!(op.0.as_str(), "=" | "<>" | "<" | ">" | "<=" | ">=") {
        // An unknown operator is Word's error when the first expression is a number holding the
        // symbol (`IF 1=1 …`). Word reads a word holding it (`IF a=b …`) in other ways.
        let tight = !left.1 && left.0.starts_with(|c: char| c.is_ascii_digit()) && left.0.contains(['=', '<', '>']);
        return tight.then(|| IF_UNKNOWN_OP.to_string());
    }
    // An empty second expression lets the first text take its place (`= "yes" "no"`), and one of
    // several words passes for a text (`= John Smith "yes"`).
    let texts_in_place = matches!(rest, [first, _] if first.1 || right.1);
    let (left, right) = (if_operand(left, &named)?, if_operand(right, &named)?);
    let numbers = [&left, &right].iter().all(|o| o.kind == IfKind::Word && o.number().is_some());
    if !numbers && !texts_in_place {
        return None;
    }
    use std::cmp::Ordering::{Greater, Less};
    let holds = match op.0.as_str() {
        "=" => if_equal(&left, &right)?,
        "<>" => !if_equal(&left, &right)?,
        "<" => if_order(&left, &right)? == Less,
        ">" => if_order(&left, &right)? == Greater,
        "<=" => if_order(&left, &right)? != Greater,
        _ => if_order(&left, &right)? != Less,
    };
    Some(rest.get(if holds { 0 } else { 1 }).map(|w| w.0.clone()).unwrap_or_default())
}

/// What an unquoted word of an `IF` expression names.
pub(super) enum IfName {
    /// Nothing: it is text or a number.
    Word,
    /// A bookmark, or a `SET` value, with this text.
    Text(String),
    /// A bookmark whose text isn't read here (it ends in another paragraph).
    Unread,
}

/// The text of the bookmark `name` that starts at `start` as an `IF` compares it, blanks included.
pub(super) fn if_bookmark(doc: &wordcraft_doc::Document, name: &str, start: &Pos) -> IfName {
    if !bookmark_ends_in_its_paragraph(doc, name, start) {
        return IfName::Unread;
    }
    bookmark_raw_text_at(doc, name, start).map_or(IfName::Unread, IfName::Text)
}

/// Where the text of an `IF` expression comes from.
#[derive(Clone, Copy, PartialEq)]
enum IfKind {
    Quoted,
    Word,
    Bookmark,
}

struct IfOperand {
    text: String,
    kind: IfKind,
}

fn if_operand((text, quoted): &(String, bool), named: impl Fn(&str) -> IfName) -> Option<IfOperand> {
    let (text, kind) = match if *quoted { IfName::Word } else { named(text) } {
        IfName::Unread => return None,
        IfName::Text(t) => (t, IfKind::Bookmark),
        IfName::Word => (text.clone(), if *quoted { IfKind::Quoted } else { IfKind::Word }),
    };
    Some(IfOperand { text, kind })
}

impl IfOperand {
    /// A plain number: digits, with well-formed thousands groups and a decimal point allowed.
    fn number(&self) -> Option<f64> {
        let t = self.text.trim();
        let (whole, frac) = t.split_once('.').unwrap_or((t, ""));
        let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
        let grouped = whole.split(',').enumerate().all(|(i, g)| digits(g) && (i == 0 || g.len() == 3));
        if !grouped || !digits(frac) || whole.starts_with(',') {
            return None;
        }
        t.replace(',', "").parse::<f64>().ok().filter(|n| n.is_finite())
    }

    /// Text Word may read a number out of in ways not followed here: `2+3` is 5, `50%` 0.5, `5km`
    /// 5, and a bookmark's `item 5` 5 and `3 4` 7. A word of the code starting with a letter
    /// (`Plan2`) is only text.
    fn maybe_number(&self) -> bool {
        self.text.contains(char::is_numeric) && self.number().is_none() && !(self.kind == IfKind::Word && self.text.starts_with(char::is_alphabetic))
    }
}

/// How Word compares two `IF` expressions that aren't a pattern: as numbers or as text. Measured
/// in Word for Windows: a quoted text is text, except beside a number written in the code before
/// it (`5 = "5.0"` holds, `"5" = 5.0` and a bookmark's `5` = `"5.0"` don't); anything else is a
/// number where both are. `None` where Word may read a number this doesn't.
fn if_as_numbers(left: &IfOperand, right: &IfOperand) -> Option<Option<std::cmp::Ordering>> {
    if left.kind == IfKind::Quoted || (left.kind == IfKind::Bookmark && right.kind == IfKind::Quoted) {
        return Some(None);
    }
    match (left.number(), right.number()) {
        (Some(a), Some(b)) => Some(a.partial_cmp(&b)),
        _ if left.text != right.text && (left.maybe_number() || (right.kind != IfKind::Quoted && right.maybe_number())) => None,
        _ => Some(None),
    }
}

/// Are the two expressions equal, a `*` or `?` of the code in the second matching as a pattern?
fn if_equal(left: &IfOperand, right: &IfOperand) -> Option<bool> {
    if right.kind != IfKind::Bookmark && right.text.contains(['*', '?']) {
        // Unquoted after a number (`25 = 2*`) it isn't Word's pattern.
        let unsure = right.kind == IfKind::Word && left.kind != IfKind::Quoted && (left.number().is_some() || left.maybe_number());
        return (!unsure).then(|| wildcard_match(&left.text, &right.text));
    }
    Some(match if_as_numbers(left, right)? {
        Some(o) => o.is_eq(),
        None => case_order(&left.text, &right.text).is_some_and(std::cmp::Ordering::is_eq),
    })
}

fn if_order(left: &IfOperand, right: &IfOperand) -> Option<std::cmp::Ordering> {
    if_as_numbers(left, right)?.or_else(|| word_order(&left.text, &right.text))
}

/// The words of an `IF` code after its name and before its first switch: each a quoted text (the
/// quotes dropped, `true`) or a run of non-blank characters. In a quoted text a backslash keeps
/// the character after it from ending the text, and both stay in it, as Word for Windows shows
/// them (`"He said \"yes\""` shows `He said \"yes\"`, `"a\\b"` shows `a\\b`). `None` when two or
/// more blanks separate two words, as they do around a nested field with an empty result.
fn if_words(instr: &str) -> Option<Vec<(String, bool)>> {
    let mut out = Vec::new();
    let mut blanks = 0usize;
    let mut chars = instr.trim_start().chars().skip_while(|c| !c.is_whitespace()).peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            blanks += 1;
            continue;
        }
        if c == '\\' {
            break;
        }
        if blanks > 1 && !out.is_empty() {
            return None;
        }
        blanks = 0;
        if c == '"' {
            chars.next();
            let mut w = String::new();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => {
                        w.push(c);
                        w.extend(chars.next());
                    }
                    c => w.push(c),
                }
            }
            out.push((w, true));
        } else {
            let mut w = String::new();
            while let Some(&c) = chars.peek().filter(|c| !c.is_whitespace()) {
                w.push(c);
                chars.next();
            }
            out.push((w, false));
        }
    }
    Some(out)
}

/// Word's order of two texts that differ in case alone, `None` for others: the first letter of
/// different case decides, lowercase before titlecase (`ǅ`) before uppercase. Letters Unicode
/// holds twice (`K` and the Kelvin sign) are equal, as in Word.
fn case_order(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let case = |c: char| if c.is_uppercase() { 2u8 } else { u8::from(!c.is_lowercase() && !c.to_lowercase().eq([c])) };
    (a == b || a.to_lowercase() == b.to_lowercase()).then(|| a.chars().map(case).cmp(b.chars().map(case)))
}

/// Word's text order: letters compared regardless of case first, then by [`case_order`]. `None`
/// for different texts outside ASCII: Word sorts those by the rules of their language (`é` before
/// `f`, the Thai `เก` before `ขา`), not by code point.
fn word_order(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    case_order(a, b).or_else(|| {
        let (a, b) = (a.to_lowercase(), b.to_lowercase());
        (a.is_ascii() && b.is_ascii()).then(|| a.cmp(&b))
    })
}

/// Does `text` match `pattern`, `?` standing for any one character and `*` for any run?
fn wildcard_match(text: &str, pattern: &str) -> bool {
    let (t, p): (Vec<char>, Vec<char>) = (text.chars().collect(), pattern.chars().collect());
    // The last `*` seen and where the text stood then, to retry from.
    let (mut ti, mut pi, mut star) = (0usize, 0usize, None::<(usize, usize)>);
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(&c) if c == '?' || c == t[ti] => {
                ti += 1;
                pi += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    p[pi.min(p.len())..].iter().all(|&c| c == '*')
}

/// The property name of a `DOCPROPERTY` field: the word (or quoted text) after the field name,
/// before any switch (`DOCPROPERTY "Project Name" \* MERGEFORMAT`).
pub(super) fn doc_property_arg(instr: &str) -> Option<String> {
    let rest = instr.trim().split_once(char::is_whitespace)?.1.trim_start();
    let name = match rest.strip_prefix('"') {
        Some(q) => q.split('"').next().unwrap_or(""),
        None => rest.split([' ', '\\']).next().unwrap_or(""),
    };
    (!name.is_empty()).then(|| name.to_string())
}

/// The value of a document property under the name a `DOCPROPERTY` field uses: a custom property
/// when one has this name, else the built-in property (English names, case-insensitively, as
/// Word's field accepts) from `core`. `None` for a name this application doesn't know.
pub(super) fn doc_property(doc: &wordcraft_doc::Document, core: &wordcraft_doc::CoreProps, name: &str) -> Option<String> {
    if let Some(v) = doc.custom_prop(name) {
        return Some(v.to_string());
    }
    let c = core;
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "title" => c.title.clone(),
        "subject" => c.subject.clone(),
        "author" | "creator" => c.creator.clone(),
        "keywords" => c.keywords.clone(),
        "comments" | "description" => c.description.clone(),
        "category" => c.category.clone(),
        "lastmodifiedby" | "last modified by" | "lastsavedby" | "last saved by" => c.last_modified_by.clone(),
        "revisionnumber" | "revision number" | "revision" => c.revision.to_string(),
        _ => return None,
    })
}

/// A field's `\@` date picture: the quoted text after it (switches may follow), or one word.
pub fn date_picture(instr: &str) -> Option<String> {
    let rest = instr.split_once("\\@")?.1.trim_start();
    let pic = match rest.strip_prefix('"') {
        Some(q) => q.split('"').next().unwrap_or(""),
        None => rest.split_whitespace().next().unwrap_or(""),
    };
    (!pic.is_empty()).then(|| pic.to_string())
}

/// The text a bookmark marks (field results included), up to its end in the same paragraph or
/// the paragraph's end. `None` when there is no such bookmark.
pub fn bookmark_text(doc: &wordcraft_doc::Document, name: &str) -> Option<String> {
    let (_, start) = doc.bookmarks().into_iter().find(|(n, _)| n == name)?;
    bookmark_text_at(doc, name, &start)
}

/// Does the bookmark `name` that starts at `start` end in the paragraph it starts in?
pub(super) fn bookmark_ends_in_its_paragraph(doc: &wordcraft_doc::Document, name: &str, start: &Pos) -> bool {
    doc.para(start.story, &start.path).is_some_and(|para| {
        para.object_offsets()
            .into_iter()
            .any(|o| o > start.off && matches!(para.object_at(o), Some(InlineObject::BookmarkEnd { name: n }) if n == name))
    })
}

/// [`bookmark_text`] for the bookmark `name` that starts at `start`, for a caller that has
/// looked the document's bookmarks up once.
pub(super) fn bookmark_text_at(doc: &wordcraft_doc::Document, name: &str, start: &Pos) -> Option<String> {
    bookmark_raw_text_at(doc, name, start).map(|t| t.trim().to_string())
}

/// [`bookmark_text_at`] with the blanks at its ends.
fn bookmark_raw_text_at(doc: &wordcraft_doc::Document, name: &str, start: &Pos) -> Option<String> {
    let para = doc.para(start.story, &start.path)?;
    let end = para
        .object_offsets()
        .into_iter()
        .find(|o| *o > start.off && matches!(para.object_at(*o), Some(InlineObject::BookmarkEnd { name: n }) if n == name))
        .unwrap_or(para.len());
    Some(doc.copy_range(start, &Pos { off: end, ..start.clone() }).plain_text())
}
