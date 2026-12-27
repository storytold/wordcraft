//! Literal replacement with an explicit one-to-one mapping between words.

use wordcraft_doc::para::{OBJ, Run};

use super::{CmdError, CmdResult, Session, sel_result, type_text_effect};

/// Keep separators as separate pieces so a space between two differently formatted words
/// takes its own formatting. Each non-whitespace piece must fit inside one source run.
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive(char::is_whitespace).flat_map(|part| {
        let word = part.trim_end_matches(char::is_whitespace);
        [word, &part[word.len()..]].into_iter().filter(|piece| !piece.is_empty())
    })
}

fn mapped_runs(s: &Session, text: &str) -> Result<Vec<Run>, CmdError> {
    let ambiguous = || CmdError::Params("preserveFormatting requires the same whitespace and one formatting run per selected word".into());
    let (start, end) = s.sel.ordered();
    if s.sel.is_collapsed()
        || !crate::cmd::insert::selection_is_one_line(s)
        || text.is_empty()
        || text.chars().any(|c| c == OBJ || (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(CmdError::Params("preserveFormatting requires a nonempty selection and replacement on one line without objects".into()));
    }
    if s.doc.control_at(&start).is_some_and(|r| r.control.showing_placeholder) {
        return Err(CmdError::Params("preserveFormatting cannot replace a control placeholder".into()));
    }
    let para = s.doc.para_at(&start).ok_or_else(ambiguous)?;
    let source = para.text.get(start.off..end.off).ok_or_else(ambiguous)?;
    let mut runs = para.run_ranges().peekable();
    let mut offset = start.off;
    let mut replacement = pieces(text);
    let mut mapped: Vec<Run> = Vec::new();
    let mut previous_end = None;
    for old in pieces(source) {
        let new = replacement.next().ok_or_else(ambiguous)?;
        if (old.starts_with(char::is_whitespace) || new.starts_with(char::is_whitespace)) && old != new {
            return Err(ambiguous());
        }
        while runs.peek().is_some_and(|(range, _)| range.end <= offset) {
            runs.next();
        }
        let (range, props) = runs.peek().ok_or_else(ambiguous)?;
        offset += old.len();
        if offset > range.end {
            return Err(ambiguous());
        }
        if props.del.is_some() || props.link.is_some() {
            return Err(CmdError::Params("preserveFormatting cannot replace deleted text or hyperlinks".into()));
        }
        if previous_end == Some(range.end)
            && let Some(last) = mapped.last_mut()
        {
            last.len += new.len();
            continue;
        }
        previous_end = Some(range.end);
        let mut props = props.formatting();
        props.rtl = None;
        mapped.push(Run { len: new.len(), props });
    }
    if replacement.next().is_some() {
        return Err(ambiguous());
    }
    Ok(mapped)
}

pub(super) fn preserving_formatting(s: &mut Session, text: &str) -> CmdResult {
    let mut mapped = mapped_runs(s, text)?;
    // Let normal typing check protection and create the deletion and insertion revisions.
    // Only the inserted bytes get the mapped runs, even if typing merged them with a neighbour.
    type_text_effect(s, text)?;
    let end = &s.sel.focus;
    let start = end.off.checked_sub(text.len()).ok_or_else(|| CmdError::Failed("Could not locate the replacement text".into()))?;
    let para = s.doc.para_mut(end.story, &end.path)?;
    let (index, range, props) = para
        .run_ranges()
        .enumerate()
        .find_map(|(i, (range, props))| (range.start <= start && end.off <= range.end).then_some((i, range, props.clone())))
        .ok_or_else(|| CmdError::Failed("Could not locate the replacement text".into()))?;
    for run in &mut mapped {
        run.props.ins = props.ins;
    }
    if range.start < start {
        mapped.insert(0, Run { len: start - range.start, props: props.clone() });
    }
    if end.off < range.end {
        mapped.push(Run { len: range.end - end.off, props });
    }
    para.runs.splice(index..=index, mapped);
    para.normalize();
    para.touch();
    sel_result(s)
}
