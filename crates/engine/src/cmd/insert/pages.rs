//! A page's own actions, as the page's context menu offers them: Delete Page, Insert Blank Page
//! Above and Insert Blank Page Below. Each takes the page by its 0-based index, so they act on the
//! page that was right-clicked, wherever the caret is, and run the same from the CLI and MCP.
//!
//! A page in a flowing document is where its text starts: the earliest body position laid out on
//! it ([`page_start`]). A blank page is an empty paragraph that starts a page of its own (Page
//! Break Before) and ends it with a page break; deleting a page deletes the text from its start
//! to the next page's start, so a page break or section break that ends the page goes with it.

use serde_json::Value;
use wordcraft_doc::para::Paragraph;
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Block, Path, Pos, StoryRef};
use wordcraft_layout::{DocLayout, Placed};

use super::super::{delete_selection, new_revision, sel_result};
use crate::{CmdError, CmdResult, Selection, Session, p};

/// The page break character.
const BREAK: char = '\u{000C}';

/// The page actions edit the main text, so they are off while a header or footer is being
/// edited, as the page's context menu is.
pub(super) fn in_body(s: &Session) -> Option<&'static str> {
    s.in_header_footer().then_some("close the header or footer first: page actions edit the main text")
}

/// The `page` parameter: a page the layout has, or an error naming how many there are.
fn page_param(s: &mut Session, v: &Value) -> Result<(usize, std::sync::Arc<DocLayout>), CmdError> {
    let page = p::u64(v, "page").ok_or_else(|| CmdError::Params("`page` (0-based) is required".into()))?;
    let l = s.layout();
    let n = l.pages.len();
    match usize::try_from(page).ok().filter(|k| *k < n) {
        Some(k) => Ok((k, l)),
        None => Err(CmdError::Params(format!("page {page} doesn't exist: the document has {n} pages (0-based)"))),
    }
}

/// The earliest body text position laid out on page `k`: where the page's own text starts.
/// `None` for a page with no body text (the blank page an odd- or even-page section break makes).
pub(crate) fn page_start(l: &DocLayout, k: usize) -> Option<Pos> {
    l.pages
        .get(k)?
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, para, l0, .. } => {
                para.lines.get(*l0).map(|ln| Pos::new(StoryRef::Body, path.clone(), ln.start))
            }
            _ => None,
        })
        .min()
}

/// Whether any body text of the top-level table at block `t` is laid out on page `k`.
fn table_on_page(l: &DocLayout, k: usize, t: u32) -> bool {
    l.pages.get(k).is_some_and(|pg| {
        pg.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if path.0.len() > 1 && path.0.first() == Some(&t)))
    })
}

/// Where page `k`'s text starts, as a place to edit: a paragraph in the main text, or, for a page
/// that starts with a table, the table's top-level block with `true`. A page that starts inside
/// a table continuing from the page before is refused: its rows are not a place to break the page.
fn page_edge(l: &DocLayout, k: usize, at: Pos) -> Result<(Pos, bool), CmdError> {
    if at.path.0.len() == 1 {
        return Ok((at, false));
    }
    let t = at.path.0.first().copied().unwrap_or(0);
    if k > 0 && table_on_page(l, k - 1, t) {
        return Err(CmdError::Failed(format!(
            "page {} starts inside a table that continues from the page before; select its rows to delete or break them instead",
            k + 1
        )));
    }
    Ok((Pos::new(StoryRef::Body, Path::top(t as usize), 0), true))
}

/// The first page from `k` on that has body text of its own, with where that text starts.
fn next_start(l: &DocLayout, k: usize) -> Option<(usize, Pos)> {
    (k..l.pages.len()).find_map(|j| page_start(l, j).map(|at| (j, at)))
}

impl Session {
    /// The text a page action on page `page` is for: where the page's own text starts, and where the next text after
    /// the page does. While both stay, with the document unchanged, the page number still means the same page, however
    /// the view has laid the document out since.
    pub fn page_span(&mut self, page: usize) -> (Option<Pos>, Option<Pos>) {
        let l = self.layout();
        (page_start(&l, page), next_start(&l, page + 1).map(|(_, at)| at))
    }
}

/// An empty paragraph that starts a page of its own, ending it with a page break when `brk`.
/// With Track Changes on, it is a tracked insertion. It is never hidden, whatever the style says:
/// a hidden page break makes no page.
fn blank_para(s: &mut Session, brk: bool) -> Paragraph {
    let mut props = CharProps { hidden: Some(false), ..CharProps::default() };
    if s.doc.settings.track_changes {
        props.ins = Some(new_revision(s, wordcraft_doc::RevisionKind::Insert));
    }
    let mut para = Paragraph::new();
    para.props.page_break_before = Some(true);
    if brk {
        let _ = para.insert_text(0, &BREAK.to_string(), &props);
    }
    para.mark = props;
    para
}

/// Puts a blank page before the top-level block at `block` and the caret on it.
fn blank_before(s: &mut Session, block: usize) -> CmdResult {
    // Between two paragraphs of a block-level control the new paragraph would be its content.
    crate::cmd::controls::check_insert(s, &Pos::body(block, 0))?;
    let para = blank_para(s, true);
    s.doc.insert_block(StoryRef::Body, &Path::top(block), Block::Para(para))?;
    s.sel = Selection::caret(Pos::body(block, 0));
    s.touch();
    sel_result(s)
}

/// Puts a blank page where page `k`'s text starts.
fn blank_at(s: &mut Session, l: &DocLayout, k: usize, at: Pos) -> CmdResult {
    let (at, _) = page_edge(l, k, at)?;
    if at.off == 0 {
        return blank_before(s, at.path.last());
    }
    // The page starts partway through a paragraph: two page breaks there end the page before
    // where it ended and leave a page of their own. The paragraph is not split, so its lines and
    // indents stay as they were.
    // Formatting picked at the old caret is not for them, and they are never hidden, whatever the
    // style says: a hidden page break makes no page.
    s.pending = None;
    s.pending_at = None;
    s.sel = Selection::caret(at.clone());
    super::super::type_text(s, &format!("{BREAK}{BREAK}"))?;
    let end = s.sel.focus.clone();
    s.doc.para_mut(StoryRef::Body, &end.path)?.format(end.off.saturating_sub(2 * BREAK.len_utf8()), end.off, &|c| c.hidden = Some(false))?;
    s.sel = Selection::caret(Pos { off: at.off + BREAK.len_utf8(), ..at });
    sel_result(s)
}

/// `page.insertBlankAbove`: a blank page before page `page`, which moves down one.
pub(super) fn insert_above(s: &mut Session, v: &Value) -> CmdResult {
    let (k, l) = page_param(s, v)?;
    let Some((j, at)) = next_start(&l, k) else {
        return insert_at_end(s);
    };
    blank_at(s, &l, j, at)
}

/// `page.insertBlankBelow`: a blank page after page `page`.
pub(super) fn insert_below(s: &mut Session, v: &Value) -> CmdResult {
    let (k, l) = page_param(s, v)?;
    match next_start(&l, k + 1) {
        Some((j, at)) => blank_at(s, &l, j, at),
        None => insert_at_end(s),
    }
}

/// A blank page at the end of the document: an empty last paragraph that starts a page.
fn insert_at_end(s: &mut Session) -> CmdResult {
    let n = s.doc.body.len();
    let para = blank_para(s, false);
    s.doc.insert_block(StoryRef::Body, &Path::top(n), Block::Para(para))?;
    s.sel = Selection::caret(Pos::body(n, 0));
    s.touch();
    sel_result(s)
}

/// `page.delete`: deletes the text laid out on page `page`, from where it starts to where the
/// next page's starts, so a page or section break ending the page goes too. On the last page the
/// break that made the page goes as well, so the page itself goes.
pub(super) fn delete(s: &mut Session, v: &Value) -> CmdResult {
    let (k, l) = page_param(s, v)?;
    let Some(start) = page_start(&l, k) else {
        return Err(CmdError::Failed(format!("page {} has no text of its own: a section break that starts on an odd or even page makes it", k + 1)));
    };
    let (mut start, table_start) = page_edge(&l, k, start)?;
    if table_start {
        // The table's very start: a deletion from there takes the whole table. Its first cell may
        // start with a table of its own, so that is the first paragraph however deep it lies.
        let t = start.path.0.first().copied();
        let first = s.doc.para_paths(StoryRef::Body).into_iter().find(|p| p.0.first().copied() == t);
        start = Pos::new(StoryRef::Body, first.unwrap_or(start.path), 0);
    }
    let mut last_kept = None;
    let mut last = false;
    // The last page's own Page Break Before, when no paragraph comes before it to take the break.
    let mut drop_break = false;
    let end = match next_start(&l, k + 1) {
        Some((j, at)) => {
            let (at, table) = page_edge(&l, j, at)?;
            if table {
                // Up to the end of the paragraph before the table the next page starts with.
                let before = at.path.last().checked_sub(1).and_then(|i| match s.doc.body.get(i).map(|b| &**b) {
                    Some(Block::Para(p)) => Some(Pos::body(i, p.len())),
                    _ => None,
                });
                before.ok_or_else(|| {
                    CmdError::Failed(format!("page {} ends where a table meets another table; select the text to delete instead", k + 1))
                })?
            } else {
                at
            }
        }
        None => {
            // The last page: the page break, Page Break Before or section break that made it goes
            // with its text, joining it to the page before (#6432).
            if k > 0 {
                // A page starting with a table: back from the table's own block, when a
                // paragraph comes before it to take the break from.
                let from = if table_start { Pos::body(start.path.0.first().copied().unwrap_or(0) as usize, 0) } else { start.clone() };
                let back = break_before(s, from.clone());
                if back != from {
                    start = back;
                } else {
                    // A table before it: the paragraph stays, without the break that made the page.
                    drop_break = !table_start && from.off == 0;
                }
            }
            last = true;
            let end = s.doc.end_of(StoryRef::Body);
            // The paragraph the deletion starts in keeps its own properties: not the last page's
            // Page Break Before, which would leave the page behind.
            last_kept = s.doc.para(StoryRef::Body, &start.path).filter(|_| start.path != end.path).map(|p| (p.props.clone(), p.mark.clone()));
            end
        }
    };
    // An empty last paragraph after a table: only its Page Break Before goes, its own or its
    // style's. Without one the paragraph is on this page because the table fills the page before,
    // and nothing here would take the page away.
    let drop_break = drop_break
        && !s.doc.settings.track_changes
        && s.doc.para(StoryRef::Body, &start.path).is_some_and(|p| s.doc.styles.resolve_para(&p.props).page_break_before);
    let only_break = drop_break && start == end;
    if start >= end && !only_break {
        return Err(CmdError::Failed(format!("page {} has no text of its own to delete", k + 1)));
    }
    // Page Break Before is paragraph formatting, which Restrict Editing may limit to the styles.
    if drop_break && crate::cmd::protect::enforced(&s.doc) && s.doc.settings.protect_formatting {
        return Err(CmdError::Disabled("page.delete: formatting is limited to the document's styles, so the page's Page Break Before stays".into()));
    }
    // Whole paragraphs going: the paragraph after them keeps its own properties, as when their
    // marks are selected and deleted in Word (the join would give it the first one's).
    let whole = !last && start.off == 0 && end.off == 0 && start.path.0.len() == 1 && end.path.0.len() == 1;
    let keep = if s.doc.settings.track_changes {
        None
    } else if whole {
        s.doc.para(StoryRef::Body, &end.path).map(|p| (p.props.clone(), p.mark.clone()))
    } else {
        last_kept
    };
    let at = if only_break {
        crate::cmd::controls::check_insert(s, &start)?;
        start
    } else {
        s.sel = Selection { anchor: start, focus: end };
        delete_selection(s)?
    };
    if let Some((props, mark)) = keep
        && let Ok(p) = s.doc.para_mut(StoryRef::Body, &at.path)
    {
        p.props = props;
        p.mark = mark;
        p.touch();
    }
    if drop_break && let Ok(p) = s.doc.para_mut(StoryRef::Body, &at.path) {
        // Off, not unset: the paragraph's style may start a page too.
        p.props.page_break_before = Some(false);
        p.touch();
    }
    s.sel = Selection::caret(at);
    s.touch();
    // Deleting the last page takes the page away, or nothing: what is left of it may not fit on the page before, such as
    // the paragraph after a table that fills its page. A tracked deletion keeps its text, and the page, until accepted.
    if last && k > 0 && !s.doc.settings.track_changes && s.layout().pages.len() >= l.pages.len() {
        return Err(CmdError::Failed(format!(
            "page {} would stay as an empty page: the page before has no room for the paragraph left on it",
            k + 1
        )));
    }
    sel_result(s)
}

/// The last page's start moved back over the break that made the page: a page break just before
/// it, or the end of the paragraph before (its mark, with any section break or a following Page
/// Break Before, joins the last page's text to it).
fn break_before(s: &Session, start: Pos) -> Pos {
    if start.off > 0 {
        let brk = s.doc.para(StoryRef::Body, &start.path).is_some_and(|p| p.text.get(..start.off).is_some_and(|t| t.ends_with(BREAK)));
        return if brk { Pos { off: start.off - BREAK.len_utf8(), ..start } } else { start };
    }
    let Some(i) = start.path.last().checked_sub(1) else { return start };
    match s.doc.body.get(i).map(|b| &**b) {
        Some(Block::Para(p)) => {
            let off = if p.text.ends_with(BREAK) { p.len() - BREAK.len_utf8() } else { p.len() };
            Pos::body(i, off)
        }
        _ => start,
    }
}
