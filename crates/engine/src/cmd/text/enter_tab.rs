use super::autoformat::{
    EnterAutoFormat, apply_border_line, apply_heading_line, apply_table_line, border_line, heading_line, table_line, type_with_overtype_caret,
    typing_options,
};
use super::unicode::ins_char;
use super::{CmdError, CmdResult, NumRef, Pos, Selection, Session, Value, delete_selection, sel_result, split_para, type_text};

/// The sentences a sample-text formula repeats.
const RAND_SENTENCES: [&str; 3] = [
    "A blank page leaves room for a new idea.",
    "The morning light falls across a notebook on the desk.",
    "Small changes in spacing can give a story a different rhythm.",
];
const LOREM_SENTENCES: [&str; 3] = [
    "Lorem ipsum dolor sit amet, consectetur adipiscing elit.",
    "Sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.",
    "Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat.",
];

/// A sample-text formula: `=rand(p,l)` or `=lorem(p,l)`, with `p` paragraphs of `l` lines
/// each. `None` when the text is not a formula, or its counts are out of range (bounded
/// counts keep typed input from allocating without limit).
fn sample_formula(text: &str) -> Option<(usize, usize, &'static [&'static str])> {
    let (args, sentences) = if let Some(args) = text.strip_prefix("=rand(") {
        (args, &RAND_SENTENCES[..])
    } else {
        (text.strip_prefix("=lorem(")?, &LOREM_SENTENCES[..])
    };
    let args = args.strip_suffix(')')?;
    if args.contains(['(', ')']) {
        return None;
    }
    let count = |arg: &str| arg.trim().parse::<usize>().ok().filter(|n| (1..=200).contains(n));
    let counts = if args.is_empty() {
        Some((5, 3))
    } else if let Some((p, s)) = args.split_once(',') {
        count(p).zip(count(s))
    } else {
        count(args).map(|p| (p, 3))
    };
    let (paragraphs, lines) = counts.unwrap_or((5, 3));
    Some((paragraphs, lines, sentences))
}

/// The paragraph the sample-text formula would expand, if the caret is at the end of one.
fn sample_paragraph(s: &Session) -> Option<&wordcraft_doc::Paragraph> {
    let at = &s.sel.focus;
    let para = s.doc.para_at(at)?;
    if !s.sel.is_collapsed() || at.off != para.len() {
        return None;
    }
    Some(para)
}

/// Exact sample-text formulas; bounded counts keep typed input from allocating without limit.
fn sample_text(s: &Session) -> Option<String> {
    let para = sample_paragraph(s)?;
    let (paragraphs, lines, sentences) = sample_formula(&para.text)?;
    let mut text = String::new();
    for _ in 0..paragraphs {
        for sentence in sentences.iter().cycle().take(lines) {
            if !text.is_empty() && !text.ends_with('\r') {
                text.push(' ');
            }
            text.push_str(sentence);
        }
        text.push('\r');
    }
    Some(text)
}

/// The paragraphs the sample-text formula at the caret expands into, if Enter would expand
/// it now.
fn sample_expansion_paragraphs(s: &Session) -> Option<usize> {
    let para = sample_paragraph(s)?;
    sample_formula(&para.text).map(|(paragraphs, _, _)| paragraphs)
}

/// `text.lineBreak`: Shift+Enter. A one-line plain text control (or a check box or list) takes no
/// line break, as it takes no paragraph break: it stays one line.
pub(super) fn line_break(s: &mut Session, _: &Value) -> CmdResult {
    if crate::cmd::controls::refuses_paragraph(s) {
        return sel_result(s);
    }
    super::unicode::insert_break(s, '\n')
}

/// `text.newParagraph`: Enter, unless the selection is in a control that takes no paragraph break.
pub(super) fn new_paragraph(s: &mut Session, _: &Value) -> CmdResult {
    // Enter in a one-line plain text control (or a check box or list), or on a selected picture or
    // shape, does nothing, as in Word (#4126).
    if crate::cmd::controls::refuses_paragraph(s) || crate::cmd::objects::object_selection(s).is_some() {
        return sel_result(s);
    }
    enter(s, true)?;
    sel_result(s)
}

/// Most lines `text.insert` with `paragraphs` types in one call, for every caller (control
/// channel, CLI, MCP): each line is an Enter, with its AutoFormat and AutoCorrect, so the work
/// grows with the line count. More is refused before anything is typed (#3692).
///
/// The same limit as any other text insertion ([`crate::cmd::MAX_INSERTED_PARAGRAPHS`]): one call
/// may not make more paragraphs however its text arrives.
pub const MAX_TYPED_PARAGRAPHS: usize = crate::cmd::MAX_INSERTED_PARAGRAPHS;

/// `text.insert` with `paragraphs`: each line typed as it is (`raw`), and between lines the
/// paragraph break Enter makes ([`enter`]: its AutoFormat and AutoCorrect), all in one command, so
/// one undo step instead of a command and a whole-document snapshot per line (#3692). Where
/// Enter would do nothing (a one-line control, a check box, a list) the text is refused and,
/// like any failed command, nothing of it stays. More than [`MAX_TYPED_PARAGRAPHS`] lines are
/// refused before anything is typed.
pub(super) fn insert_paragraphs(s: &mut Session, text: &str) -> CmdResult {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.split(['\n', '\r', '\u{2029}']).collect();
    if lines.len() > MAX_TYPED_PARAGRAPHS {
        return Err(CmdError::Params(format!(
            "text.insert: `text` has {} lines; type at most {MAX_TYPED_PARAGRAPHS} paragraphs per call",
            lines.len()
        )));
    }
    // A sample-text formula expands into paragraphs of its own when Enter ends it
    // (`=rand(200,1)` is 200 paragraphs), so the paragraphs the call would make are counted
    // before any of it is typed: the breaks between the lines, plus the paragraphs each
    // formula expands to.
    let paragraphs = paragraphs_made(s, &lines);
    if paragraphs > MAX_TYPED_PARAGRAPHS {
        return Err(CmdError::Params(format!(
            "text.insert: `text` would make {paragraphs} paragraphs; type at most {MAX_TYPED_PARAGRAPHS} paragraphs per call"
        )));
    }
    // The paragraphs the call really makes are counted as it goes: before each Enter, what
    // that Enter will make is known — a plain break, the paragraphs a sample-text formula
    // expands into, or the cells of the table a table line becomes. A request over the limit
    // is refused before the paragraphs are made.
    let overtyped = typing_options(s, &text);
    let mut made = 0usize;
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            if crate::cmd::controls::refuses_paragraph(s) {
                return Err(CmdError::Disabled("text.insert: this content control takes no paragraph breaks".into()));
            }
            let adds = paragraphs_of_enter(s);
            if made + adds > MAX_TYPED_PARAGRAPHS {
                return Err(CmdError::Params(format!(
                    "text.insert: `text` would make {} paragraphs; type at most {MAX_TYPED_PARAGRAPHS} paragraphs per call",
                    made + adds
                )));
            }
            made += adds;
            enter(s, false)?;
        }
        if !line.is_empty() {
            type_with_overtype_caret(s, line, overtyped)?;
        }
    }
    sel_result(s)
}

/// The paragraphs the Enter at the caret makes: a plain break, the paragraphs a
/// sample-text formula expands into, or the cells of the table a table line becomes.
fn paragraphs_of_enter(s: &Session) -> usize {
    if let Some(paragraphs) = sample_expansion_paragraphs(s) {
        return paragraphs;
    }
    if let Some(cols) = super::autoformat::table_line(s, &s.sel.focus) {
        // The line's paragraph becomes a table of one row and stays emptied after it: a
        // paragraph per cell, and the paragraph the line was typed in.
        return cols.len();
    }
    1
}

/// The paragraphs `lines` would make: the breaks between them, plus the paragraphs a
/// sample-text formula expands to when Enter ends it.
///
/// A formula expands only when it ends a paragraph of its own, so what the first Enter
/// expands is the paragraph the first line is typed into: the caret's paragraph with the
/// selection replaced by that line.
fn paragraphs_made(s: &Session, lines: &[&str]) -> usize {
    let mut n = lines.len().saturating_sub(1);
    // The first Enter ends the paragraph the first line is typed into. It expands a formula
    // only when the selection is collapsed then: an empty first line leaves the selection
    // as it is, and a selection that is not collapsed is deleted with the formula rather
    // than expanded.
    if let Some(first) = lines.first()
        && (!first.is_empty() || s.sel.is_collapsed())
        && let Some(text) = first_paragraph_text(s, first)
        && let Some((paragraphs, _, _)) = sample_formula(&text)
    {
        n += paragraphs - 1;
    }
    // The other Enters end the paragraph of the line before them.
    for line in lines.iter().skip(1).take(lines.len().saturating_sub(2)) {
        if let Some((paragraphs, _, _)) = sample_formula(line) {
            n += paragraphs - 1;
        }
    }
    n
}

/// The text of the paragraph the first line is typed into, as it will be when the first
/// Enter ends it: the caret's paragraph with the selection replaced by that line.
///
/// `None` when the first line does not leave the caret at the end of that paragraph, which
/// is where a formula has to be for Enter to expand it.
fn first_paragraph_text(s: &Session, first: &str) -> Option<String> {
    let (a, b) = s.sel.ordered();
    // The text goes in where the selection was: at its start, and the paragraphs the
    // selection spans are joined into one. Across two cells the deletion takes the cells
    // out instead of joining two paragraphs, so nothing is predicted there.
    let parent = |p: &wordcraft_doc::Path| p.0.len().saturating_sub(1);
    let (a_parent, b_parent) = (parent(&a.path), parent(&b.path));
    if a_parent != b_parent || a.path.0[..a_parent] != b.path.0[..b_parent] {
        return None;
    }
    // The caret ends where the first line ends: at the end of the paragraph the selection
    // ended in, which is where a formula has to be for Enter to expand it.
    if b.off != s.doc.para_at(&b)?.text.len() {
        return None;
    }
    // What stays before the first line is the text before the selection: in the paragraph
    // the selection started in, which the deletion joins to the one it ended in.
    let prefix = s.doc.para_at(&a)?.text.get(..a.off)?;
    let mut out = String::with_capacity(prefix.len() + first.len());
    out.push_str(prefix);
    out.push_str(first);
    Some(out)
}

/// Enter's paragraph break once a control has allowed it: `=rand()` sample text, AutoFormat of a
/// border or table line, AutoCorrect of the word it ends, else a plain split. With `undo_step`
/// an AutoFormat is recorded as its own undo step after the plain Enter, as in Word; without it
/// (typed paragraphs, one undo step for all) no extra snapshot is taken.
fn enter(s: &mut Session, undo_step: bool) -> Result<(), CmdError> {
    crate::cmd::controls::prepare_edit(s)?;
    if let Some(text) = sample_text(s) {
        let end = s.sel.focus.clone();
        s.sel = Selection { anchor: Pos { off: 0, ..end.clone() }, focus: end };
        return type_text(s, &text);
    }
    let mut at = delete_selection(s)?;
    let auto = border_line(s, &at)
        .map(EnterAutoFormat::Border)
        .or_else(|| table_line(s, &at).map(EnterAutoFormat::Table))
        .or_else(|| heading_line(s, &at).map(EnterAutoFormat::Heading));
    if let Some(auto) = auto {
        // Word: Undo right after reverts only the AutoFormat, so the typed characters come back
        // and the Enter stays. Record that plain Enter as its own undo step.
        let plain = if undo_step {
            let (doc, sel) = (s.doc.clone(), s.sel.clone());
            let new = split_para(s, &at)?;
            s.sel = Selection::caret(new);
            Some((std::mem::replace(&mut s.doc, doc), std::mem::replace(&mut s.sel, sel)))
        } else {
            None
        };
        match auto {
            EnterAutoFormat::Border(line) => apply_border_line(s, &at, line)?,
            EnterAutoFormat::Table(cols) => apply_table_line(s, &at, &cols)?,
            EnterAutoFormat::Heading(level) => apply_heading_line(s, &at, level)?,
        }
        s.goal_x = None;
        if let Some((plain_doc, plain_sel)) = plain {
            s.push_undo("AutoFormat", plain_doc, plain_sel);
        }
        return Ok(());
    }
    // Enter finishes a word like a space does ("teh" → "the", sentence capitals, links).
    if s.sel.is_collapsed() && at.off > 0 {
        // A `*bold*` or `_italic_` word: like the border lines above, Undo right after brings
        // the marks back and the Enter stays.
        let plain = crate::cmd::tools::has_emphasis(s, true).then(|| (s.doc.clone(), s.sel.clone()));
        if let Some((doc, sel)) = plain {
            // Removes the marks, then AutoCorrects the word as without them.
            crate::cmd::tools::autocorrect_word(s, true)?;
            crate::cmd::tools::AutoCap::clear_uncommitted(&mut s.autocap);
            let (done_doc, done_sel) = (std::mem::replace(&mut s.doc, doc), std::mem::replace(&mut s.sel, sel));
            let new = split_para(s, &at)?;
            let c = s.doc.para_at(&new).map(|p| p.mark.clone()).unwrap_or_default();
            s.sel = Selection::caret(new);
            let plain_doc = std::mem::replace(&mut s.doc, done_doc);
            let plain_sel = std::mem::replace(&mut s.sel, done_sel);
            let new = split_para(s, &s.sel.focus.clone())?;
            let p = s.doc.para_mut(new.story, &new.path)?;
            // The new paragraph is formatted as after a plain Enter (the closing mark's
            // formatting, or none when the next style starts afresh); its mark keeps its revisions.
            let (ins, del, fmt_change) = (p.mark.ins, p.mark.del, p.mark.fmt_change.take());
            p.mark = wordcraft_doc::props::CharProps { ins, del, fmt_change, ..c };
            p.touch();
            s.sel = Selection::caret(new);
            s.goal_x = None;
            s.push_undo("AutoFormat", plain_doc, plain_sel);
            return Ok(());
        }
        let typed = undo_step.then(|| (s.doc.clone(), s.sel.clone()));
        crate::cmd::tools::autocorrect_word(s, true)?;
        let corrected = typed.filter(|(doc, sel)| s.doc.para_at(&sel.focus) != doc.para_at(&sel.focus));
        if let Some((doc, sel)) = corrected {
            // Undo right after Enter reverts only the AutoCorrect: the word comes back as typed
            // and the paragraph break stays, as after a space.
            let (done_doc, done_sel) = (std::mem::replace(&mut s.doc, doc), std::mem::replace(&mut s.sel, sel.clone()));
            let new = split_para(s, &sel.focus)?;
            s.sel = Selection::caret(new);
            let (plain_doc, plain_sel) = (std::mem::replace(&mut s.doc, done_doc), std::mem::replace(&mut s.sel, done_sel));
            let at = s.sel.focus.clone();
            let new = split_para(s, &at)?;
            s.sel = Selection::caret(new);
            s.goal_x = None;
            s.push_undo("AutoFormat", plain_doc, plain_sel);
            // Undo right after it makes the capitalised word an exception.
            let depth = s.undo_steps_so_far();
            if let Some(c) = s.autocap.as_mut() {
                c.commit_depth(depth);
            }
            crate::cmd::tools::AutoCap::clear_uncommitted(&mut s.autocap);
            return Ok(());
        }
        crate::cmd::tools::AutoCap::clear_uncommitted(&mut s.autocap);
        at = s.sel.focus.clone();
    }
    let new = split_para(s, &at)?;
    s.sel = Selection::caret(new);
    s.goal_x = None;
    Ok(())
}

/// In a table: next cell (adds a row at the end). At the start of a list item: demote. With "Set
/// left- and first-indent with tabs and backspaces" on, at the start of a line of a paragraph with
/// text: indent. Else a tab.
pub(super) fn tab(s: &mut Session, _: &Value) -> CmdResult {
    if let Some((tpath, r, c)) = s.sel.focus.path.cell() {
        let story = s.sel.focus.story;
        let Some(t) = s.doc.table(story, &tpath) else { return ins_char(s, '\t') };
        let row_len = t.rows.get(r).map(|x| x.cells.len()).unwrap_or(0);
        let (nr, nc) = if c + 1 < row_len { (r, c + 1) } else { (r + 1, 0) };
        if nr >= t.rows.len() {
            let t = s.doc.table_mut(story, &tpath)?;
            t.insert_row(nr, r);
        }
        let mut path = tpath.0.clone();
        path.extend([nr as u32, nc as u32, 0]);
        let start = Pos { story, path: wordcraft_doc::Path(path), off: 0 };
        // Select the cell's content like Word.
        let end_path = s.doc.para_paths(story).into_iter().rfind(|q| q.0.starts_with(&start.path.0[..start.path.0.len() - 1]));
        let end = end_path.map(|q| {
            let off = s.doc.para(story, &q).map(|x| x.len()).unwrap_or(0);
            Pos { story, path: q, off }
        });
        s.sel = Selection { anchor: start.clone(), focus: end.unwrap_or(start) };
        return sel_result(s);
    }
    let f = s.sel.focus.clone();
    if s.sel.is_collapsed()
        && f.off == 0
        && let Some(n) = s.doc.para_at(&f).and_then(|x| x.props.numbering)
        && n.num != 0
    {
        let para = s.doc.para_mut(f.story, &f.path)?;
        let level = n.level.saturating_add(1).min(8);
        para.props.numbering = Some(NumRef { num: n.num, level });
        if level != n.level {
            crate::cmd::para::drop_direct_indents(&mut para.props);
        }
        para.touch();
        return sel_result(s);
    }
    if s.sel.is_collapsed() && tab_indent_on(s) && tab_indents(s, &f) {
        return indent_by_tab(s, &f);
    }
    let whole_para = !s.sel.is_collapsed() && s.sel.anchor.path == s.sel.focus.path && {
        let (a, b) = s.sel.ordered();
        a.off == 0 && s.doc.para_at(&a).is_some_and(|p| b.off == p.len())
    };
    if !s.sel.is_collapsed() && (s.sel.anchor.path != s.sel.focus.path || whole_para) {
        // Several paragraphs or a whole paragraph selected: increase indent.
        return crate::cmd::para::indent(s, &Value::Null);
    }
    ins_char(s, '\t')
}

/// Is AutoFormat As You Type's "Set left- and first-indent with tabs and backspaces" on? Not
/// while the document limits formatting to its styles: the indents are direct formatting.
pub(super) fn tab_indent_on(s: &Session) -> bool {
    let ac = &s.prefs.autocorrect;
    ac.enabled && ac.tab_indent && !(crate::cmd::protect::enforced(&s.doc) && s.doc.settings.protect_formatting)
}

/// Does Tab at `f` indent instead of typing a tab? Only at the start of a line of a paragraph
/// with text. Not before the first line of a list item numbered by its style, where Tab types a
/// tab character as with the option off.
fn tab_indents(s: &mut Session, f: &Pos) -> bool {
    let Some(para) = s.doc.para_at(f).filter(|p| !p.is_empty()) else { return false };
    if f.off == 0 {
        return s.doc.styles.resolve_para(&para.props).numbering.is_none_or(|n| n.num == 0);
    }
    let l = s.layout();
    l.line_bounds(f, s.page_hint).is_some_and(|(a, _)| a == *f)
}

/// Tab before the first line indents the first line by one default tab stop; before any other
/// line, or when the first line is indented or hanging already, it indents the whole paragraph.
/// Before a later line of a list item, numbered directly or by its style, it takes the item down
/// a level.
fn indent_by_tab(s: &mut Session, f: &Pos) -> CmdResult {
    let Some(para) = s.doc.para_at(f) else { return sel_result(s) };
    let r = s.doc.styles.resolve_para(&para.props);
    if f.off > 0
        && para.props.numbering.is_none()
        && let Some(n) = r.numbering.filter(|n| n.num != 0)
    {
        let p = s.doc.para_mut(f.story, &f.path)?;
        let level = n.level.saturating_add(1).min(8);
        p.props.numbering = Some(NumRef { num: n.num, level });
        if level != n.level {
            crate::cmd::para::drop_direct_indents(&mut p.props);
        }
        p.touch();
        return sel_result(s);
    }
    if f.off == 0 && r.indent_first == 0.0 && r.indent_chars[2] == 0.0 {
        let tab = s.doc.settings.default_tab.max(1.0);
        let p = s.doc.para_mut(f.story, &f.path)?;
        p.props.indent_first = Some(tab);
        p.props.cancel_char_indents(false, false, true);
        p.touch();
        return sel_result(s);
    }
    crate::cmd::para::indent(s, &Value::Null)
}

pub(super) fn back_tab(s: &mut Session, _: &Value) -> CmdResult {
    if let Some((tpath, r, c)) = s.sel.focus.path.cell() {
        let story = s.sel.focus.story;
        let (nr, nc) = if c > 0 {
            (r, c - 1)
        } else if r > 0 {
            (r - 1, s.doc.table(story, &tpath).and_then(|t| t.rows.get(r - 1)).map(|x| x.cells.len().saturating_sub(1)).unwrap_or(0))
        } else {
            return sel_result(s);
        };
        let mut path = tpath.0.clone();
        path.extend([nr as u32, nc as u32, 0]);
        s.sel = Selection::caret(Pos { story, path: wordcraft_doc::Path(path), off: 0 });
        return sel_result(s);
    }
    let f = s.sel.focus.clone();
    if let Some(n) = s.doc.para_at(&f).and_then(|x| x.props.numbering).filter(|n| n.num != 0) {
        let para = s.doc.para_mut(f.story, &f.path)?;
        let level = n.level.saturating_sub(1);
        para.props.numbering = Some(NumRef { num: n.num, level });
        if level != n.level {
            crate::cmd::para::drop_direct_indents(&mut para.props);
        }
        para.touch();
        return sel_result(s);
    }
    crate::cmd::para::outdent(s, &Value::Null)
}
