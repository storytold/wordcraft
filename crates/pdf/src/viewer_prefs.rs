//! Ask PDF viewers to show the document title instead of the file name (issue #6465).
//!
//! The title is written to the Info dictionary by [`crate::metadata`], but a viewer shows it in
//! its title bar only when the catalog says `/ViewerPreferences <</DisplayDocTitle true>>`
//! (PDF/UA-1 7.1, WCAG 2.4.2). The vendored krilla writes that entry only when a PDF/UA
//! validator is on and has no option for it, so it is added here, after the file is written.
//!
//! The entry goes in as an incremental update (ISO 32000-1 7.5.6): a new revision of the catalog
//! object, a classic cross-reference section for that one object, and a trailer that points back
//! to the old section with `/Prev`. Every existing byte stays where it was, so no offset changes.
//! krilla writes a classic `xref` table and the catalog as a plain indirect object (never inside
//! an object stream), which is all this reads. Any other shape leaves the file as it was.

/// How far from the end of the file `startxref` is looked for.
const TAIL: usize = 1024;
/// The largest object number or offset read (ten digits is all a classic xref entry holds).
const MAX_OFFSET: u64 = 9_999_999_999;

/// `bytes` with `/ViewerPreferences <</DisplayDocTitle true>>` in the catalog when that can be
/// done safely, otherwise `bytes` unchanged (with a warning when the file was not understood).
pub(crate) fn display_doc_title(bytes: Vec<u8>) -> Vec<u8> {
    match append_update(&bytes) {
        Ok(Some(update)) => {
            let mut out = bytes;
            out.extend_from_slice(&update);
            out
        }
        Ok(None) => bytes,
        Err(why) => {
            log::warn!("PDF: the title is not set to show in the viewer's title bar ({why})");
            bytes
        }
    }
}

/// The bytes to append, or `None` when the catalog already has `/ViewerPreferences`.
fn append_update(pdf: &[u8]) -> Result<Option<Vec<u8>>, &'static str> {
    let start = pdf.len().saturating_sub(TAIL);
    let tail = pdf.get(start..).ok_or("short file")?;
    let at = rfind(tail, b"startxref").ok_or("no startxref")? + start;
    let (prev, _) = number(pdf, at + b"startxref".len()).ok_or("bad startxref")?;
    if pdf.get(prev..prev.saturating_add(4)) != Some(b"xref".as_slice()) {
        return Err("the cross-reference data is not a classic table");
    }
    let trailer_at = find(pdf, prev, b"trailer").ok_or("no trailer")?;
    let (trailer_start, trailer_end) = dict_span(pdf, trailer_at + b"trailer".len()).ok_or("bad trailer")?;
    let trailer = pdf.get(trailer_start..trailer_end).ok_or("bad trailer")?;
    if find(trailer, 0, b"/Prev").is_some() || find(trailer, 0, b"/XRefStm").is_some() {
        return Err("the file already has several revisions");
    }
    let (root, generation) = reference(trailer, b"/Root").ok_or("no /Root")?;
    let offset = xref_offset(pdf, prev + b"xref".len(), root)?;
    // The object must start where the table says.
    let header = format!("{root} {generation} obj");
    let body = pdf.get(offset..).ok_or("bad catalog offset")?;
    if !body.starts_with(header.as_bytes()) {
        return Err("the catalog is not where the table says");
    }
    let (open, close) = dict_span(pdf, offset + header.len()).ok_or("the catalog is not a dictionary")?;
    let catalog = pdf.get(open..close).ok_or("bad catalog")?;
    if find(catalog, 0, b"/ViewerPreferences").is_some() {
        return Ok(None);
    }
    let after = skip_space(pdf, close);
    if pdf.get(after..after + 6) != Some(b"endobj".as_slice()) {
        return Err("the catalog is not a plain dictionary");
    }
    let inner = catalog.get(..catalog.len().saturating_sub(2)).ok_or("bad catalog")?;

    let mut out = Vec::new();
    let new_object = pdf.len() + 1;
    out.push(b'\n');
    out.extend_from_slice(header.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(inner);
    out.extend_from_slice(b"\n/ViewerPreferences <</DisplayDocTitle true>>\n>>\nendobj\n");
    let new_xref = pdf.len() + out.len();
    if u64::try_from(new_xref).map_or(true, |at| at > MAX_OFFSET) {
        return Err("the file is too large for a classic cross-reference entry");
    }
    out.extend_from_slice(format!("xref\n{root} 1\n{new_object:010} {generation:05} n \ntrailer\n").as_bytes());
    let trailer_inner = trailer.get(..trailer.len().saturating_sub(2)).ok_or("bad trailer")?;
    out.extend_from_slice(trailer_inner);
    out.extend_from_slice(format!("/Prev {prev}\n>>\nstartxref\n{new_xref}\n%%EOF\n").as_bytes());
    Ok(Some(out))
}

/// The byte offset the table that starts at `from` (just after `xref`) gives for object `want`.
fn xref_offset(pdf: &[u8], from: usize, want: usize) -> Result<usize, &'static str> {
    let mut at = from;
    loop {
        let Some((first, next)) = number(pdf, at) else { return Err("no entry for the catalog") };
        let (count, next) = number(pdf, next).ok_or("bad subsection")?;
        // Entries are 20 bytes each, after the line that holds the subsection header.
        let mut entry = skip_space(pdf, next);
        let size = count.checked_mul(20).ok_or("bad subsection")?;
        if (first..first.saturating_add(count)).contains(&want) {
            entry = entry.saturating_add((want - first).saturating_mul(20));
            let (offset, next) = number(pdf, entry).ok_or("bad entry")?;
            let (_, next) = number(pdf, next).ok_or("bad entry")?;
            let flag = pdf.get(skip_space(pdf, next)).copied();
            return if flag == Some(b'n') { Ok(offset) } else { Err("the catalog is not in use") };
        }
        at = entry.checked_add(size).ok_or("bad subsection")?;
        if at > pdf.len() {
            return Err("subsection runs past the file");
        }
    }
}

/// The non-negative number at `at` (after white space) and the position after it.
fn number(pdf: &[u8], at: usize) -> Option<(usize, usize)> {
    let start = skip_space(pdf, at);
    let mut end = start;
    while pdf.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    let digits = pdf.get(start..end).filter(|d| !d.is_empty() && d.len() <= 10)?;
    let value: u64 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some((usize::try_from(value).ok()?, end))
}

/// `/Key N G R` inside `dict`: the object number and generation.
fn reference(dict: &[u8], key: &[u8]) -> Option<(usize, usize)> {
    let at = find(dict, 0, key)? + key.len();
    let (n, next) = number(dict, at)?;
    let (g, next) = number(dict, next)?;
    let r = skip_space(dict, next);
    (dict.get(r) == Some(&b'R')).then_some((n, g))
}

/// The position of the first white-space-free byte at or after `at`.
fn skip_space(pdf: &[u8], mut at: usize) -> usize {
    while pdf.get(at).is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0)) {
        at += 1;
    }
    at
}

fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let tail = hay.get(from..)?;
    tail.windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

/// The span of the dictionary that starts at `at` (after white space), from its `<<` to just
/// after its matching `>>`. Nested dictionaries, literal strings (with escapes and nested
/// parentheses) and hex strings are skipped over.
fn dict_span(pdf: &[u8], at: usize) -> Option<(usize, usize)> {
    let start = skip_space(pdf, at);
    if pdf.get(start..start + 2) != Some(b"<<".as_slice()) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while let Some(&b) = pdf.get(i) {
        match b {
            b'(' => i = literal_end(pdf, i)?,
            b'<' if pdf.get(i + 1) == Some(&b'<') => {
                depth += 1;
                i += 2;
            }
            b'<' => i = find(pdf, i, b">")? + 1,
            b'>' if pdf.get(i + 1) == Some(&b'>') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some((start, i));
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// The position after the literal string that opens at `open`.
fn literal_end(pdf: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while let Some(&b) = pdf.get(i) {
        match b {
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
