//! Caret movement and selection.

use serde_json::Value;
use wordcraft_doc::math_edit::MathPos;
use wordcraft_doc::para::{NBSP, OBJ};
use wordcraft_doc::props::TextDirection;
use wordcraft_doc::{InlineObject, Paragraph, Path, Pos, StoryRef};
use wordcraft_geom::{Point, Rect};
use wordcraft_layout::hit::{LineHit, page_lines};
use wordcraft_layout::{Placed, ViewMode};

use super::{parse_pos, sel_result};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

const EXTEND: &str = r#"{"extend"?: bool}"#;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("caret.left", "Left", "Navigation", |s, v| lr(s, v, true)).key("Left").params(EXTEND).pure(),
        CommandSpec::new("caret.right", "Right", "Navigation", |s, v| lr(s, v, false)).key("Right").params(EXTEND).pure(),
        CommandSpec::new("caret.up", "Up", "Navigation", |s, v| vert(s, v, -1)).key("Up").params(EXTEND).pure(),
        CommandSpec::new("caret.down", "Down", "Navigation", |s, v| vert(s, v, 1)).key("Down").params(EXTEND).pure(),
        // In a right-to-left paragraph the word to the left is the next one. On macOS ⌘←/⌘→ go
        // to the line's start and end, as in Word for Mac and every Mac text field (#954).
        CommandSpec::new("caret.wordLeft", "Word Left", "Navigation", |s, v| mv(s, v, if rtl_para(s) { word_right } else { word_left }))
            .key(super::mac_or("Alt+Left", "Mod+Left / Alt+Left"))
            .params(EXTEND)
            .pure(),
        CommandSpec::new("caret.wordRight", "Word Right", "Navigation", |s, v| mv(s, v, if rtl_para(s) { word_left } else { word_right }))
            .key(super::mac_or("Alt+Right", "Mod+Right / Alt+Right"))
            .params(EXTEND)
            .pure(),
        CommandSpec::new("caret.home", "Line Start", "Navigation", |s, v| line(s, v, true))
            .key(super::mac_or("Home / Mod+Left", "Home"))
            .params(EXTEND)
            .pure(),
        CommandSpec::new("caret.end", "Line End", "Navigation", |s, v| line(s, v, false))
            .key(super::mac_or("End / Mod+Right", "End"))
            .params(EXTEND)
            .pure(),
        CommandSpec::new("caret.paraUp", "Paragraph Up", "Navigation", |s, v| mv(s, v, para_up)).key("Mod+Up / Alt+Up").params(EXTEND).pure(),
        CommandSpec::new("caret.paraDown", "Paragraph Down", "Navigation", |s, v| mv(s, v, para_down))
            .key("Mod+Down / Alt+Down")
            .params(EXTEND)
            .pure(),
        CommandSpec::new("caret.docStart", "Document Start", "Navigation", |s, v| mv(s, v, doc_start)).key("Mod+Home").params(EXTEND).pure(),
        CommandSpec::new("caret.docEnd", "Document End", "Navigation", |s, v| mv(s, v, |s, _| s.doc.end_of(s.sel.focus.story)))
            .key("Mod+End")
            .params(EXTEND)
            .pure(),
        CommandSpec::new("caret.pageUp", "Page Up", "Navigation", |s, v| page(s, v, -1)).key("PageUp").params(EXTEND).pure(),
        CommandSpec::new("caret.pageDown", "Page Down", "Navigation", |s, v| page(s, v, 1)).key("PageDown").params(EXTEND).pure(),
        CommandSpec::new("caret.previousHeading", "Previous Heading", "Navigation", |s, _| heading(s, false)).pure(),
        CommandSpec::new("caret.nextHeading", "Next Heading", "Navigation", |s, _| heading(s, true)).pure(),
        CommandSpec::new("caret.set", "Set Caret", "Navigation", set)
            .params(r#"{"pos": Pos, "extend"?: bool} | {"page": n, "x": pt, "y": pt}"#)
            .pure(),
        CommandSpec::new("select.all", "Select All", "Home › Editing › Select", select_all)
            .key("Mod+A")
            .params(r#"{"whole"?: bool (default true: select the whole story; false: grow through the cell, row and table first)}"#)
            .pure(),
        CommandSpec::new("select.range", "Select Range", "Navigation", select_range).params(r#"{"anchor": Pos, "focus": Pos}"#).pure(),
        CommandSpec::new("select.word", "Select Word", "Navigation", select_word).pure(),
        CommandSpec::new("select.sentence", "Select Sentence", "Navigation", select_sentence).pure(),
        CommandSpec::new("select.paragraph", "Select Paragraph", "Navigation", select_paragraph).pure(),
        CommandSpec::new("select.dragUnit", "Extend Selection by Units", "Navigation", drag_unit)
            .params(r#"{"unit": "word|sentence|line|paragraph|document", "start": Pos, "end": Pos, "pos": Pos}"#)
            .pure(),
        CommandSpec::new("select.line", "Select Line", "Navigation", select_line).params(r#"{"pos"?: Pos}"#).pure(),
        CommandSpec::new("select.text", "Select Text", "Navigation", select_text).params(r#"{"text": string, "occurrence"?: n}"#).pure(),
        CommandSpec::new("select.collapse", "Collapse Selection", "Navigation", |s, v| {
            let to_end = p::bool(v, "end").unwrap_or(false);
            let (a, b) = s.sel.ordered();
            s.sel = Selection::caret(if to_end { b } else { a });
            sel_result(s)
        })
        .key("Escape")
        .params(r#"{"end"?: bool (default false: collapse to the start; true: to the end)}"#)
        .pure(),
    ]
}

/// Move to the next outline heading in the document body. From inside a heading, Previous/Next
/// means the strictly preceding/following heading. Only resolved levels 0–8 qualify, as in the
/// Navigation pane; non-body locations and document edges are no-ops.
fn heading(s: &mut Session, next: bool) -> CmdResult {
    let from = &s.sel.focus;
    if from.story != StoryRef::Body {
        return sel_result(s);
    }
    let hidden_in_outline = (s.view.mode == ViewMode::Outline).then(|| {
        let levels = wordcraft_layout::outline::levels(&s.doc);
        wordcraft_layout::outline::hidden(&levels, &s.view.outline.view())
    });
    let is_heading = |path: &Path| {
        if hidden_in_outline.as_ref().is_some_and(|hidden| match path.0.as_slice() {
            [block] => hidden.get(*block as usize) != Some(&false),
            _ => true,
        }) {
            return false;
        }
        s.doc.para(StoryRef::Body, path).is_some_and(|para| {
            let props = s.doc.styles.resolve_para(&para.props);
            props.outline_level.is_some_and(|level| level < 9) && !props.style.starts_with("TOC") && !para.plain_text().trim().is_empty()
        })
    };
    let paths = s.doc.para_paths(StoryRef::Body);
    let path = if next {
        paths.into_iter().find(|path| path > &from.path && is_heading(path))
    } else {
        paths.into_iter().rev().find(|path| path < &from.path && is_heading(path))
    };
    if let Some(path) = path {
        s.goal_x = None;
        apply(s, Pos::new(StoryRef::Body, path, 0), false);
    }
    sel_result(s)
}

fn extend(v: &Value) -> bool {
    p::bool(v, "extend").unwrap_or(false)
}

fn apply(s: &mut Session, to: Pos, ext: bool) {
    let moved = if ext { s.sel.focus != to } else { s.sel.anchor != to || s.sel.focus != to };
    if ext {
        s.sel.focus = to;
    } else {
        s.sel = Selection::caret(to);
    }
    if moved {
        s.pending = None;
    }
}

fn mv(s: &mut Session, v: &Value, f: fn(&mut Session, &Pos) -> Pos) -> CmdResult {
    let ext = extend(v);
    s.goal_x = None;
    let from = s.sel.focus.clone();
    let to = f(s, &from);
    apply(s, to, ext);
    sel_result(s)
}

fn doc_start(s: &mut Session, from: &Pos) -> Pos {
    // When the document starts with a repeated table heading, go to its original
    // occurrence. A header or footer, on the other hand, stays on the current page.
    if from.story == StoryRef::Body {
        s.set_page_hint(0);
    }
    s.doc.start_of(from.story)
}

/// Does the caret's paragraph read right to left?
fn rtl_para(s: &Session) -> bool {
    s.doc.para_at(&s.sel.focus).is_some_and(|p| s.doc.styles.resolve_para(&p.props).bidi)
}

/// Is the caret's paragraph bidirectional (right to left, or with right-to-left text)? Arrow keys
/// move visually there.
fn bidi_para(s: &Session, pos: &Pos) -> bool {
    s.doc.para_at(pos).is_some_and(|p| wordcraft_doc::bidi::has_rtl(&p.text) || s.doc.styles.resolve_para(&p.props).bidi)
}

/// Left/Right: with a selection and no Shift, collapse to its edge.
fn lr(s: &mut Session, v: &Value, is_left: bool) -> CmdResult {
    if let Some(t) = turn(s) {
        // Vertical text (#8986): Left/Right change line; top-to-bottom lines stack leftwards.
        return line_step(s, v, (t == TextDirection::Down) == is_left, is_left);
    }
    lr_along(s, v, is_left, true)
}

/// The text direction at the caret when it is in turned (vertical) text.
fn turn(s: &mut Session) -> Option<TextDirection> {
    let l = s.layout();
    l.turn_at(&s.sel.focus, s.page_hint)
}

/// Vertical text: to the next (`next`) or previous line, at the same distance along it. With no
/// such line in the caret's flow (a table cell's only line, the last column), Left/Right step along
/// the text as they did before (`is_left`: backwards).
fn line_step(s: &mut Session, v: &Value, next: bool, is_left: bool) -> CmdResult {
    let ext = extend(v);
    if !ext && !s.sel.is_collapsed() {
        let (a, b) = s.sel.ordered();
        s.sel = Selection::caret(if next { b } else { a });
        s.goal_x = None;
        return sel_result(s);
    }
    let l = s.layout();
    let from = s.sel.focus.clone();
    let to = match l.turned_line(&from, s.goal_x, next, s.page_hint) {
        Some((p, g)) => {
            s.goal_x = Some(g);
            p
        }
        None => return lr_along(s, v, is_left, true),
    };
    let gx = s.goal_x;
    apply(s, to, ext);
    s.goal_x = gx;
    sel_result(s)
}

/// Left/Right as a step along the text (`is_left`: backwards). `sideways`: the key points to the left or right of the page. Up and
/// Down in turned text don't, and go on to the next cell in document order.
fn lr_along(s: &mut Session, v: &Value, is_left: bool, sideways: bool) -> CmdResult {
    let ext = extend(v);
    if !ext && !s.sel.is_collapsed() {
        let (a, b) = s.sel.ordered();
        // The left edge of a selection in right-to-left text is its logical end.
        let to_start = is_left != rtl_para(s);
        s.sel = Selection::caret(if to_start { a } else { b });
        s.goal_x = None;
        return sel_result(s);
    }
    if bidi_para(s, &s.sel.focus) {
        return visual_lr(s, v, is_left, sideways);
    }
    let from = s.sel.focus.clone();
    // Equation entry and the grapheme step start at the same visible edge.
    let hidden = s.layout_hides_deleted(from.story);
    let edge = logical_edge(s, &from, is_left, hidden);
    if !ext
        && !s.math_left
        && let Some(r) = into_equation(s, &from, edge, is_left, hidden)
    {
        return r;
    }
    s.goal_x = None;
    let to = step_from_edge(s, &from, edge, is_left, sideways.then_some(is_left));
    apply(s, to, ext);
    sel_result(s)
}

/// Left/Right onto an equation opens it, at its end from the right and at its start from the
/// left, as in Word (#4138). Leaving it puts the caret on the far side, so the same arrow then
/// moves on instead of going back in. A caret.left/right that itself left an equation (sent
/// while editing one) moves on too.
fn into_equation(s: &mut Session, from: &Pos, edge: usize, is_left: bool, hidden: wordcraft_layout::HideDeleted) -> Option<CmdResult> {
    let off = if is_left { edge.checked_sub(OBJ.len_utf8())? } else { edge };
    let para = s.doc.para_at(from)?;
    if !matches!(para.object_at(off), Some(InlineObject::Equation { .. })) || (hidden.any() && hidden.hides(&s.doc, para.props_of_char(off).del)) {
        return None;
    }
    s.sel = Selection::caret(Pos { off, ..from.clone() });
    s.goal_x = None;
    s.pending = None;
    Some(super::equation::edit_at(s, (!is_left).then(MathPos::default)))
}

/// Left/Right in bidirectional text: one caret position to the left or right on the screen.
/// Past the line's visual end the caret goes to the neighbouring line in reading order (the
/// previous line when moving toward the paragraph's start edge).
fn visual_lr(s: &mut Session, v: &Value, is_left: bool, sideways: bool) -> CmdResult {
    let ext = extend(v);
    let side = sideways.then_some(is_left);
    s.goal_x = None;
    let from = s.sel.focus.clone();
    let l = s.layout();
    let to = match l.visual_step(&from, is_left, s.page_hint) {
        Some(wordcraft_layout::VisualStep::Moved(p)) => p,
        Some(wordcraft_layout::VisualStep::Edge { start, stop, last_line, rtl }) => {
            let at = |off| Pos { off, ..from.clone() };
            if is_left == rtl && !last_line {
                at(stop)
            } else {
                let back = is_left != rtl;
                let end = at(if back { start } else { s.doc.para_at(&from).map_or(stop, |p| p.len()) });
                // The step goes from the end of the text. In mixed text the caret can be elsewhere, and stays there if there is no step.
                Some(logical_step(s, &end, back, side)).filter(|to| *to != end).unwrap_or_else(|| from.clone())
            }
        }
        None => logical_step(s, &from, is_left, side),
    };
    apply(s, to, ext);
    sel_result(s)
}

/// Find the run containing `byte` from the nearer end of `para`.
fn run_at_byte(para: &Paragraph, byte: usize) -> Option<(usize, std::ops::Range<usize>)> {
    if byte >= para.len() {
        return None;
    }
    if byte < para.len() / 2 {
        para.run_ranges().enumerate().find_map(|(i, (range, _))| range.contains(&byte).then_some((i, range)))
    } else {
        let mut end = para.len();
        para.runs.iter().enumerate().rev().find_map(|(i, run)| {
            let start = end.saturating_sub(run.len);
            let range = start..end;
            end = start;
            range.contains(&byte).then_some((i, range))
        })
    }
}

/// The two ends of a hidden deletion share a caret position. Cross the hidden
/// span before taking the normal grapheme step, including adjacent deletions.
fn hidden_deletion_edge(para: &Paragraph, off: usize, is_left: bool, hides: impl Fn(Option<u32>) -> bool) -> usize {
    // At a run boundary, inspect the byte on the side the caret is moving toward.
    let Some(byte) = off.checked_sub(usize::from(is_left)) else { return off };
    let Some((i, range)) = run_at_byte(para, byte) else { return off };
    if !hides(para.runs[i].props.del) {
        return off;
    }
    if is_left {
        range.start - para.runs[..i].iter().rev().take_while(|run| hides(run.props.del)).map(|run| run.len).sum::<usize>()
    } else {
        range.end + para.runs[i + 1..].iter().take_while(|run| hides(run.props.del)).map(|run| run.len).sum::<usize>()
    }
}

fn logical_edge(s: &Session, from: &Pos, is_left: bool, hidden: wordcraft_layout::HideDeleted) -> usize {
    if hidden.any()
        && let Some(para) = s.doc.para_at(from)
    {
        return hidden_deletion_edge(para, from.off, is_left, |del| hidden.hides(&s.doc, del));
    }
    from.off
}

fn logical_step(s: &mut Session, from: &Pos, is_left: bool, visual_left: Option<bool>) -> Pos {
    let edge = logical_edge(s, from, is_left, s.layout_hides_deleted(from.story));
    step_from_edge(s, from, edge, is_left, visual_left)
}

/// Step from `edge` one caret stop back or forward. `is_left` is the logical direction; when
/// the step would leave a table cell, `visual_left` picks the cell on that visual side of the
/// row instead of document paragraph order (`None`: document order).
fn step_from_edge(s: &mut Session, from: &Pos, edge: usize, is_left: bool, visual_left: Option<bool>) -> Pos {
    if let Some(para) = s.doc.para_at(from) {
        if is_left && edge > 0 {
            return Pos { off: para.prev_boundary(edge), ..from.clone() };
        }
        if !is_left && edge < para.len() {
            return Pos { off: para.next_boundary(edge), ..from.clone() };
        }
    }
    let logical = step_to_neighbor(s, from, is_left, !s.view.show_markup);
    let Some(visual_left) = visual_left else { return logical };
    // At the start or end of the story step_to_neighbor returns the original position.
    let goes_on_in = |part: &[u32]| logical.path != from.path && logical.path.0.starts_with(part);
    let ordinary = is_left == visual_left && !bidi_para(s, &logical);
    // The caret's cell, then the cell that holds its table, as long as the step leaves them.
    let path = &from.path.0;
    for cell in (3..path.len()).rev().step_by(3) {
        // A step to another paragraph of this cell, or into a table in it, stays in the cell.
        if goes_on_in(&path[..cell]) {
            return logical;
        }
        let table = &path[..cell - 2];
        // In ordinary text the logical step enters the first/last paragraph of the next
        // cell. A hit at the old caret's height could skip several of those paragraphs.
        let by_side = !ordinary || s.doc.table(from.story, &Path(table.to_vec())).is_some_and(|t| t.props.bidi_visual);
        if by_side && let Some(to) = visual_cell_neighbor(s, from, cell, visual_left, &logical) {
            return to;
        }
        if goes_on_in(table) {
            return logical;
        }
    }
    logical
}

/// Enter the facing edge of the next cell on this visual side. `cell` is how much of the caret's path
/// names its cell: less than all for the cell that holds the caret's table. Only compare cells
/// belonging to the same story, table and row (paths can repeat across stories).
fn visual_cell_neighbor(s: &mut Session, from: &Pos, cell: usize, left: bool, logical: &Pos) -> Option<Pos> {
    let path = &from.path.0;
    let (table, row_path) = (path.get(..cell - 2)?, path.get(..cell - 1)?);
    let (row, col) = (*path.get(cell - 2)? as usize, *path.get(cell - 1)? as usize);
    let l = s.layout();
    let caret = l.caret_on(from, s.page_hint)?;
    let items = |page: usize| l.pages.get(page).into_iter().flat_map(|p| p.items.iter().chain(&p.header).chain(&p.footer));
    let cells = |page: usize| {
        let cell = |it: &Placed| match it {
            Placed::Cell { story, table: t, row: r, cell: c, rect, covered: false, .. } if *story == from.story && t.0 == table && *r == row => {
                Some((*c, *rect))
            }
            _ => None,
        };
        items(page).filter_map(cell).collect::<Vec<_>>()
    };
    // The parts of the row in the order of its text: it can go on in the next column of text and on the next page.
    let first = (0..caret.page).rev().take_while(|page| !cells(*page).is_empty()).last().unwrap_or(caret.page);
    let pages = (first..l.pages.len()).map(|page| (page, cells(page))).take_while(|(_, cells)| !cells.is_empty());
    let parts: Vec<(usize, Vec<(usize, Rect)>)> =
        pages.flat_map(|(page, cells)| cells.chunk_by(|a, b| a.0 < b.0).map(|part| (page, part.to_vec())).collect::<Vec<_>>()).collect();
    let at = Point::new(caret.x, caret.top + caret.height / 2.0);
    let part_with = |holds: &dyn Fn(&Rect) -> bool| {
        parts.iter().position(|(page, part)| *page == caret.page && part.iter().any(|(c, rect)| *c == col && holds(rect)))
    };
    let here = part_with(&|rect| rect.contains(at)).or_else(|| part_with(&|_| true))?;
    let (_, part) = parts.get(here)?;
    let mid = |rect: &Rect| rect.x + rect.w / 2.0;
    let own = part.iter().find(|(c, _)| *c == col).map(|(_, rect)| mid(rect))?;
    let mut beside: Vec<_> = part.iter().filter(|(c, rect)| *c != col && if left { mid(rect) < own } else { mid(rect) > own }).collect();
    beside.sort_by(|a, b| (mid(&a.1) - own).abs().total_cmp(&(mid(&b.1) - own).abs()));
    // Into the cell `next` in a part of the row, at the edge that faces the old cell: the line nearest to height `y`.
    let enter = |next: usize, (page, part): &(usize, Vec<(usize, Rect)>), y: f32| {
        let (_, rect) = part.iter().find(|(c, _)| *c == next)?;
        // What begins with the cell's path is in it, also the text of a table in it.
        let target = [row_path, &[next as u32]].concat();
        let in_cell =
            |story: StoryRef, p: &Path| story == from.story && p.0.starts_with(&target) && (s.view.show_markup || !wholly_deleted(s, story, p));
        // Its text as areas on the page: each upright line, and each turned paragraph as a whole.
        let area = |line: &LineHit| Rect::new(line.left, line.top, line.right - line.left, line.bottom - line.top);
        let lines = page_lines(l.pages.get(*page)?, from.story);
        let turned = items(*page).filter_map(|it| match it {
            Placed::Lines { story, path, .. } if *story == from.story => Some((path, it.turned_bounds()?)),
            _ => None,
        });
        // How far the column of a text is from the edge where the caret comes in: a table in the cell has columns of its own.
        let aside = |path: &Path, area: &Rect| {
            let (table, cell) = path.0.split_last()?.1.split_last_chunk::<2>()?;
            let mid = Point::new(area.x + area.w / 2.0, area.y + area.h / 2.0);
            items(*page).find_map(|it| match it {
                Placed::Cell { story, table: t, row, cell: c, rect: own, covered: false, .. }
                    if *story == from.story && t.0 == table && [*row as u32, *c as u32] == *cell && own.contains(mid) =>
                {
                    Some(if left { rect.right() - own.right() } else { own.x - rect.x })
                }
                _ => None,
            })
        };
        // Height counts more than the distance to the side, as for a click. The line's indents don't count.
        let distance = |(path, area): &(&Path, Rect)| (area.y - y).max(y - area.y - area.h).max(0.0) * 4.0 + aside(path, area).unwrap_or(0.0);
        let own = |(path, area): &(&Path, Rect)| in_cell(from.story, path) && area.x <= rect.right() && area.right() >= rect.x;
        let texts = lines.iter().map(|line| (line.path, area(line))).chain(turned).filter(own);
        let (_, area) = texts.min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
        // A point inside: up to 1 pt from the edges, less in a narrow cell and on a low line.
        let (dx, dy) = ((rect.w / 2.0).min(1.0), (area.h / 2.0).min(1.0));
        let x = if left { area.right() } else { area.x }.max(rect.x + dx).min(rect.right() - dx);
        let y = y.max(area.y + dy).min(area.y + area.h - dy);
        l.hit(*page, x, y, from.story).filter(|p| in_cell(p.story, &p.path))
    };
    let entered = beside.iter().find_map(|(next, _)| {
        // The text of this cell can be in a part before or after only.
        let before = || parts.iter().take(here).rev().find_map(|part| enter(*next, part, 1e5));
        let after = || parts.iter().skip(here + 1).find_map(|part| enter(*next, part, 0.0));
        enter(*next, parts.get(here)?, at.y).or_else(before).or_else(after)
    });
    // Don't bounce to the wrong side of the same row. A normal step across a row or out of the
    // table still follows document order, and at the start or end of the story there is no step.
    let wrong_side = logical.path != from.path && logical.path.0.starts_with(row_path);
    entered.or_else(|| wrong_side.then(|| from.clone()))
}

/// Layout collapses a wholly deleted paragraph in No Markup. A surviving mark still gives
/// even a paragraph without visible text a caret stop.
fn wholly_deleted(s: &Session, story: StoryRef, path: &Path) -> bool {
    s.doc.para(story, path).is_some_and(|p| p.mark.del.is_some() && p.runs.iter().all(|r| r.props.del.is_some()))
}

fn step_to_neighbor(s: &Session, from: &Pos, is_left: bool, skip_deleted: bool) -> Pos {
    let story = from.story;
    // A vertical merge's continuation has paragraphs in document order but no
    // caret stops. Skip them before using the neighbour's direction to choose a cell.
    let paths = s.doc.para_paths(story);
    let Ok(i) = paths.binary_search(&from.path) else { return from.clone() };
    let visible = |path: &&Path| !(super::references::in_merged_cell(&s.doc, story, path) || skip_deleted && wholly_deleted(s, story, path));
    let neighbor = if is_left { paths[..i].iter().rev().find(visible) } else { paths[i + 1..].iter().find(visible) };
    let Some(path) = neighbor else { return from.clone() };
    let off = if is_left { s.doc.para(story, path).map_or(0, Paragraph::len) } else { 0 };
    Pos { story, path: path.clone(), off }
}

fn visible_word_start(para: &Paragraph, off: usize, hides: impl Fn(Option<u32>) -> bool) -> Option<usize> {
    let off = para.clamp(off);
    let byte = off.checked_sub(1)?;
    let (i, range) = run_at_byte(para, byte)?;
    let mut idx = off;
    let mut seen_word = false;
    let mut seen_visible = false;
    let mut end = range.end;
    for run in para.runs[..=i].iter().rev() {
        let start = end.saturating_sub(run.len);
        let range_end = end.min(off);
        end = start;
        if hides(run.props.del) {
            continue;
        }
        let Some(slice) = para.text.get(start..range_end) else { continue };
        for (rel, c) in slice.char_indices().rev() {
            seen_visible = true;
            if wordcraft_doc::bidi::is_word_char(c) {
                seen_word = true;
                idx = start + rel;
            } else if seen_word {
                return Some(idx);
            } else {
                idx = start + rel;
            }
        }
    }
    seen_visible.then_some(idx)
}

fn visible_word_end(para: &Paragraph, off: usize, hides: impl Fn(Option<u32>) -> bool) -> Option<usize> {
    let off = para.clamp(off);
    let (i, range) = run_at_byte(para, off)?;
    let mut first_word = None;
    let mut in_space = false;
    let mut last_end = None;
    let mut run_start = range.start;
    for run in &para.runs[i..] {
        let run_end = run_start.saturating_add(run.len);
        let start = run_start.max(off);
        run_start = run_end;
        if hides(run.props.del) {
            continue;
        }
        let Some(slice) = para.text.get(start..run_end) else { continue };
        for (rel, c) in slice.char_indices() {
            let abs = start + rel;
            last_end = Some(abs + c.len_utf8());
            let is_first = first_word.is_none();
            let fw = *first_word.get_or_insert_with(|| wordcraft_doc::bidi::is_word_char(c) && c != '\'');
            let w = wordcraft_doc::bidi::is_word_char(c);
            if c == ' ' || c == NBSP {
                in_space = true;
                continue;
            }
            if in_space || (fw && !w) || (!fw && !is_first) {
                return Some(abs);
            }
        }
    }
    last_end
}

fn word_left(s: &mut Session, p: &Pos) -> Pos {
    let hidden = s.layout_hides_deleted(p.story);
    if let Some(para) = s.doc.para_at(p) {
        if hidden.any() {
            if let Some(off) = visible_word_start(para, p.off, |del| hidden.hides(&s.doc, del)) {
                return Pos { off, ..p.clone() };
            }
        } else if p.off > 0 {
            return Pos { off: para.word_start(p.off), ..p.clone() };
        }
    }
    step_to_neighbor(s, p, true, false)
}

fn word_right(s: &mut Session, p: &Pos) -> Pos {
    let hidden = s.layout_hides_deleted(p.story);
    if let Some(para) = s.doc.para_at(p) {
        if hidden.any() {
            if let Some(off) = visible_word_end(para, p.off, |del| hidden.hides(&s.doc, del)) {
                return Pos { off, ..p.clone() };
            }
        } else if p.off < para.len() {
            return Pos { off: para.word_end(p.off), ..p.clone() };
        }
    }
    step_to_neighbor(s, p, false, false)
}

fn para_up(s: &mut Session, p: &Pos) -> Pos {
    if p.off > 0 {
        return Pos { off: 0, ..p.clone() };
    }
    match s.doc.prev_para(p.story, &p.path) {
        Some(q) => Pos { story: p.story, path: q, off: 0 },
        None => p.clone(),
    }
}

fn para_down(s: &mut Session, p: &Pos) -> Pos {
    match s.doc.next_para(p.story, &p.path) {
        Some(q) => Pos { story: p.story, path: q, off: 0 },
        None => {
            let off = s.doc.para_at(p).map(|x| x.len()).unwrap_or(0);
            Pos { off, ..p.clone() }
        }
    }
}

fn vert(s: &mut Session, v: &Value, dir: i32) -> CmdResult {
    if let Some(t) = turn(s) {
        // Vertical text (#8986): Up/Down step along the line (top-to-bottom text runs down).
        return lr_along(s, v, (dir < 0) == (t == TextDirection::Down), false);
    }
    let ext = extend(v);
    let l = s.layout();
    let from = s.sel.focus.clone();
    let (to, page) = match l.vertical(&from, s.goal_x, dir, s.page_hint) {
        Some((p, gx, page)) => {
            s.goal_x = Some(gx);
            (p, page)
        }
        None => {
            // Top/bottom of the story: go to its start/end.
            let p = if dir < 0 { s.doc.start_of(from.story) } else { s.doc.end_of(from.story) };
            let hint = if from.story == StoryRef::Body { if dir < 0 { 0 } else { l.pages.len().saturating_sub(1) } } else { s.page_hint };
            let page = l.caret_on(&p, hint).map_or(s.page_hint, |c| c.page);
            (p, page)
        }
    };
    s.set_page_hint(page);
    let gx = s.goal_x;
    apply(s, to, ext);
    s.goal_x = gx;
    sel_result(s)
}

fn line(s: &mut Session, v: &Value, home: bool) -> CmdResult {
    let ext = extend(v);
    let l = s.layout();
    let from = s.sel.focus.clone();
    let to = match l.line_bounds(&from, s.page_hint) {
        Some((a, b)) => {
            if home {
                a
            } else {
                b
            }
        }
        None => from,
    };
    s.goal_x = None;
    apply(s, to, ext);
    sel_result(s)
}

/// Page Up (`dir < 0`) / Page Down: the same place on the page before or after, or in the views
/// that are one long page, the line a printed page's text above or below.
fn page(s: &mut Session, v: &Value, dir: i32) -> CmdResult {
    let ext = extend(v);
    let l = s.layout();
    let from = s.sel.focus.clone();
    // Web Layout, Draft and Outline lay the document out as one long page (#5290).
    if !s.view.read_mode && matches!(s.view.mode, ViewMode::Web | ViewMode::Draft | ViewMode::Outline) {
        // A selection can end in text a collapsed outline heading hides: page from where it shows.
        let at = if l.caret_on(&from, s.page_hint).is_none() { super::outline::shown_pos(s, &from, false) } else { None };
        let at = at.unwrap_or_else(|| from.clone());
        let Some(c) = l.caret_on(&at, s.page_hint) else { return sel_result(s) };
        let page_h = l.pages.get(c.page).map_or(0.0, |p| p.h);
        let y = (c.top + 1.0 + dir as f32 * page_step(s, &at)).min(page_h).max(0.0);
        let to = l.line_toward(&at, s.page_hint, c.x, y, dir).unwrap_or(from);
        apply(s, to, ext);
        return sel_result(s);
    }
    let Some(c) = l.caret_on(&from, s.page_hint) else { return sel_result(s) };
    let np = if dir < 0 { c.page.saturating_sub(1) } else { (c.page + 1).min(l.pages.len().saturating_sub(1)) };
    let to = if np == c.page {
        if dir < 0 { s.doc.start_of(from.story) } else { s.doc.end_of(from.story) }
    } else {
        l.hit(np, c.x, c.top + 1.0, from.story).unwrap_or(from)
    };
    s.set_page_hint(np);
    apply(s, to, ext);
    sel_result(s)
}

/// How far Page Up/Down move in the continuous views: the height of the text area of the
/// section `at` is in (the first section when `at` isn't in the body), at least an inch.
fn page_step(s: &Session, at: &Pos) -> f32 {
    let block = if at.story == StoryRef::Body { at.path.0.first().map_or(0, |&i| i as usize) } else { 0 };
    let sections = s.doc.sections();
    let sect = sections.iter().find(|(end, _)| *end >= block).or(sections.last()).map(|(_, p)| *p);
    let body = sect.map_or(0.0, |p| p.page_h - p.margin_top.abs() - p.margin_bottom.abs());
    if body.is_finite() { body.max(72.0) } else { 72.0 }
}

fn set(s: &mut Session, v: &Value) -> CmdResult {
    let ext = extend(v);
    let to = if let Some(pv) = v.get("pos") {
        parse_pos(pv).ok_or_else(|| CmdError::Params("bad `pos`".into()))?
    } else if let (Some(pg), Some(x), Some(y)) = (p::u64(v, "page"), p::f32(v, "x"), p::f32(v, "y")) {
        let story = super::story_param(s, v);
        let l = s.layout();
        let page = usize::try_from(pg).unwrap_or(usize::MAX);
        s.set_page_hint(page);
        l.hit(page, x, y, story).ok_or_else(|| CmdError::Params("no text on that page".into()))?
    } else {
        return Err(CmdError::Params("`pos` or `page`/`x`/`y` required".into()));
    };
    let to = s.doc.clamp(&to);
    s.goal_x = None;
    apply(s, to, ext);
    sel_result(s)
}

fn select_all(s: &mut Session, v: &Value) -> CmdResult {
    if s.selects_whole_story() {
        s.column = None;
        s.column_mode = false;
        return sel_result(s);
    }
    if !p::bool(v, "whole").unwrap_or(true)
        && let Some(r) = super::table::grow_select_all(s)
    {
        return r;
    }
    let st = s.sel.focus.story;
    s.sel = Selection { anchor: s.doc.start_of(st), focus: s.doc.end_of(st) };
    s.pending = None;
    s.column = None;
    s.column_mode = false;
    sel_result(s)
}

fn select_range(s: &mut Session, v: &Value) -> CmdResult {
    let a = v.get("anchor").and_then(parse_pos).ok_or_else(|| CmdError::Params("bad `anchor`".into()))?;
    let b = v.get("focus").and_then(parse_pos).ok_or_else(|| CmdError::Params("bad `focus`".into()))?;
    s.sel = Selection { anchor: s.doc.clamp(&a), focus: s.doc.clamp(&b) };
    s.pending = None;
    sel_result(s)
}

/// A unit a selection grows by: what a double-click (word), Ctrl/⌘+click (sentence) or
/// triple-click (paragraph) selects, and what dragging after it extends by. A click in the
/// selection bar (the left margin) selects a line; triple-click there the whole document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Word,
    Sentence,
    Line,
    Paragraph,
    Document,
}

impl Unit {
    pub fn parse(s: &str) -> Option<Unit> {
        match s {
            "word" => Some(Unit::Word),
            "sentence" => Some(Unit::Sentence),
            "line" => Some(Unit::Line),
            "paragraph" => Some(Unit::Paragraph),
            "document" => Some(Unit::Document),
            _ => None,
        }
    }
}

/// The word, sentence, line, paragraph or story around `at`, as (start, end). A paragraph
/// includes its mark (it ends at the start of the next paragraph in the same container, when
/// there is one), and so does its last line.
pub fn unit_range(s: &mut Session, at: &Pos, unit: Unit) -> (Pos, Pos) {
    let Some(p) = s.doc.para_at(at) else { return (at.clone(), at.clone()) };
    let len = p.len();
    let mark_end = |s: &Session| match s.doc.next_para(at.story, &at.path) {
        Some(q) if q.parent() == at.path.parent() => Pos { story: at.story, path: q, off: 0 },
        _ => Pos { off: len, ..at.clone() },
    };
    let (a, b) = match unit {
        Unit::Word => p.word_at(at.off),
        Unit::Sentence => p.sentence_at(at.off),
        Unit::Paragraph => return (Pos { off: 0, ..at.clone() }, mark_end(s)),
        Unit::Document => return (s.doc.start_of(at.story), s.doc.end_of(at.story)),
        Unit::Line => {
            let hint = s.page_hint;
            return match s.layout().line_span(at, hint) {
                Some((a, _, true)) => (a, mark_end(s)),
                Some((a, b, false)) => (a, b),
                None => (at.clone(), at.clone()),
            };
        }
    };
    (Pos { off: a, ..at.clone() }, Pos { off: b, ..at.clone() })
}

fn select_unit(s: &mut Session, unit: Unit) -> CmdResult {
    let f = s.sel.focus.clone();
    if s.doc.para_at(&f).is_some() {
        let (a, b) = unit_range(s, &f, unit);
        s.sel = Selection { anchor: a, focus: b };
        s.pending = None;
    }
    sel_result(s)
}

fn select_word(s: &mut Session, _: &Value) -> CmdResult {
    select_unit(s, Unit::Word)
}

fn select_sentence(s: &mut Session, _: &Value) -> CmdResult {
    select_unit(s, Unit::Sentence)
}

/// A triple-click (`cell: true`) on the last paragraph of a table cell selects the cell (Word
/// takes its end mark too, which shades it), so its borders then move on their own
/// (`table.resizeDrag`). Without `cell` (the ribbon's Select Paragraph) only the paragraph is selected.
fn select_paragraph(s: &mut Session, v: &Value) -> CmdResult {
    let r = select_unit(s, Unit::Paragraph);
    if v.get("cell").and_then(Value::as_bool) != Some(true) {
        return r;
    }
    let (a, b) = (s.sel.anchor.clone(), s.sel.focus.clone());
    let n = a.path.0.len();
    if a.story == b.story
        && a.path.0.len() == b.path.0.len()
        && let Some(tp) = a.path.0.get(..n.saturating_sub(3))
        && !tp.is_empty()
        && a.path.0.get(..n.saturating_sub(1)) == b.path.0.get(..n.saturating_sub(1))
        && let (Some(&row), Some(&cell)) = (a.path.0.get(n.saturating_sub(3)), a.path.0.get(n.saturating_sub(2)))
    {
        let tp = wordcraft_doc::Path(tp.to_vec());
        let (row, cell) = (row as usize, cell as usize);
        let last = s.doc.table(a.story, &tp).and_then(|t| t.rows.get(row)?.cells.get(cell)).map(|c| c.blocks.len().saturating_sub(1));
        let only = last.is_some_and(|l| a.path.0.last().is_some_and(|&i| i as usize == l));
        let grid = s.doc.table(a.story, &tp).map(|t| super::table::grid_cols(t, row, cell));
        if let (true, Some(cols)) = (only, grid) {
            return super::table::select_range(s, a.story, &tp, (row, row), cols);
        }
    }
    r
}

/// A click in the selection bar (#856): the whole line at `pos` (default: the caret's), its
/// trailing spaces and, on a paragraph's last line, the paragraph mark.
fn select_line(s: &mut Session, v: &Value) -> CmdResult {
    if let Some(pos) = v.get("pos").and_then(parse_pos) {
        s.sel = Selection::caret(s.doc.clamp(&pos));
    }
    select_unit(s, Unit::Line)
}

/// Drag after a double-click (words), triple-click (paragraphs) or Ctrl/⌘+click (sentences):
/// the selection keeps the unit first selected (`start`..`end`) and grows by whole units to
/// the one under `pos`. Dragging forward anchors at the unit's start; dragging back before it
/// anchors at its end, as in Word.
fn drag_unit(s: &mut Session, v: &Value) -> CmdResult {
    let unit = p::str(v, "unit")
        .and_then(Unit::parse)
        .ok_or_else(|| CmdError::Params("`unit` must be word, sentence, line, paragraph or document".into()))?;
    let get = |k: &str| v.get(k).and_then(parse_pos).ok_or_else(|| CmdError::Params(format!("bad `{k}`")));
    let (at, start, end) = (s.doc.clamp(&get("pos")?), s.doc.clamp(&get("start")?), s.doc.clamp(&get("end")?));
    let (start, end) = if start <= end { (start, end) } else { (end, start) };
    // Only within one story (the pointer over another story keeps the selection).
    if at.story != start.story || end.story != start.story {
        return sel_result(s);
    }
    let (us, ue) = unit_range(s, &at, unit);
    s.sel = if unit == Unit::Document {
        Selection { anchor: us, focus: ue }
    } else if at >= start {
        Selection { focus: ue.max(end.clone()), anchor: start }
    } else {
        Selection { focus: us.min(start), anchor: end }
    };
    s.goal_x = None;
    s.pending = None;
    sel_result(s)
}

/// Select the n-th occurrence of `text` in the body (agents: "select the word X").
fn select_text(s: &mut Session, v: &Value) -> CmdResult {
    let needle = p::req_str(v, "text")?;
    let n = p::u64(v, "occurrence").unwrap_or(1).max(1);
    if needle.is_empty() {
        return Err(CmdError::Params("`text` is empty".into()));
    }
    let mut count = 0;
    let story = super::story_param(s, v);
    for path in s.doc.para_paths(story) {
        let Some(p) = s.doc.para(story, &path) else { continue };
        for (i, _) in p.text.match_indices(needle) {
            count += 1;
            if count == n {
                s.sel =
                    Selection { anchor: Pos { story, path: path.clone(), off: i }, focus: Pos { story, path: path.clone(), off: i + needle.len() } };
                // Formatting picked for the old caret doesn't carry over (as `select.word`): what
                // replaces the selection takes its formatting.
                s.pending = None;
                return sel_result(s);
            }
        }
    }
    let _ = StoryRef::Body;
    Err(CmdError::Failed(format!("`{needle}` not found")))
}

#[cfg(test)]
mod heading_tests {
    use super::*;
    use wordcraft_doc::Document;

    #[test]
    fn heading_navigation_uses_body_outline_levels_without_changing_document() {
        let mut s = Session::new(Document::from_text("Intro\nFirst\nContents\nSecond\nEnd"));
        s.doc.styles.styles.push(wordcraft_doc::styles::Style {
            id: "CustomSection".into(),
            name: "Custom Section".into(),
            based_on: Some("Heading2".into()),
            ..Default::default()
        });
        assert!(s.doc.styles.get("Heading2").is_some_and(|style| style.kind == wordcraft_doc::styles::StyleKind::Paragraph));
        assert!(s.doc.styles.get("CustomSection").is_some_and(|style| style.kind == wordcraft_doc::styles::StyleKind::Paragraph));
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).expect("custom heading fixture paragraph").props.style = Some("CustomSection".into());
        let toc = s.doc.para_mut(StoryRef::Body, &Path::top(2)).expect("TOC fixture paragraph");
        toc.props.outline_level = Some(2);
        toc.props.style = Some("TOC1".into());
        s.doc.para_mut(StoryRef::Body, &Path::top(3)).expect("direct-outline fixture paragraph").props.outline_level = Some(8);
        s.doc.para_mut(StoryRef::Body, &Path::top(4)).expect("body-text fixture paragraph").props.outline_level = Some(9);
        let rev = s.rev();
        s.sel = Selection::caret(Pos::body(0, 0));
        assert!(s.run("caret.nextHeading", &Value::Null).is_ok());
        assert_eq!(s.sel.focus, Pos::body(1, 0));
        assert!(s.run("caret.nextHeading", &Value::Null).is_ok());
        assert_eq!(s.sel.focus, Pos::body(3, 0));
        s.sel = Selection::caret(Pos::body(3, 4));
        assert!(s.run("caret.previousHeading", &Value::Null).is_ok());
        assert_eq!(s.sel.focus, Pos::body(1, 0), "Previous from within a heading excludes that paragraph");
        s.sel = Selection::caret(Pos::body(1, 4));
        assert!(s.run("caret.nextHeading", &Value::Null).is_ok());
        assert_eq!(s.sel.focus, Pos::body(3, 0), "Next from within a heading excludes that paragraph and TOC entry");
        s.sel = Selection::caret(Pos::body(3, 0));
        assert!(s.run("caret.nextHeading", &Value::Null).is_ok());
        assert_eq!(s.sel.focus, Pos::body(3, 0), "the final heading is a no-op boundary");
        assert!(s.run("caret.previousHeading", &Value::Null).is_ok());
        assert_eq!(s.sel.focus, Pos::body(1, 0));
        assert_eq!(s.rev(), rev, "navigation does not change document bytes or revision");
    }

    #[test]
    fn heading_commands_are_assignable_in_qat_and_custom_keyboard() {
        let mut s = Session::new(Document::new());
        for (id, key) in [("caret.previousHeading", "Mod+Alt+Shift+J"), ("caret.nextHeading", "Mod+Alt+Shift+K")] {
            assert!(s.registry.get(id).is_some(), "{id} is in the native command registry");
            let qat = s.run("tools.customizeRibbon", &serde_json::json!({"qatAdd": id}));
            assert!(qat.is_ok(), "{id} can be added to QAT");
            assert!(qat.is_ok_and(|value| value["qat"].as_array().is_some_and(|items| items.contains(&serde_json::json!(id)))));
            assert!(s.run("tools.customizeKeyboard", &serde_json::json!({"assign": {"command": id, "key": key}})).is_ok());
            let assignment = s.run("tools.customizeKeyboard", &serde_json::json!({"key": key}));
            assert!(assignment.is_ok_and(|value| value["assignedTo"] == id), "{key} dispatches {id}");
        }
    }

    #[test]
    fn outline_heading_navigation_skips_collapsed_targets_in_both_directions() {
        let mut s = Session::new(Document::from_text("One\na\nTwo\nb\nThree\nc"));
        for (block, style) in [(0, "Heading1"), (2, "Heading2"), (4, "Heading1")] {
            s.doc.para_mut(StoryRef::Body, &Path::top(block)).expect("outline fixture heading").props.style = Some(style.into());
        }
        assert!(s.run("view.outline", &Value::Null).is_ok());
        s.sel = Selection::caret(Pos::body(0, 0));
        // Outline collapses the deepest open subheading before collapsing its parent.
        s.run("outline.collapse", &Value::Null).expect("collapse child heading");
        s.run("outline.collapse", &Value::Null).expect("collapse parent heading");
        let outline = s.view.outline.view();
        assert!(outline.collapsed.contains(&0), "the parent hides its child heading");
        for (command, block) in [("caret.nextHeading", 4), ("caret.previousHeading", 0)] {
            let result = s.run(command, &Value::Null).expect("run heading navigation");
            assert_eq!(s.sel.focus, Pos::body(block, 0), "{command} skips the hidden heading");
            assert_eq!(result["focus"], crate::cmd::pos_json(&s.sel.focus), "{command} reports the settled caret");
            assert_eq!(s.view.outline.view(), outline, "{command} preserves collapse state");
        }
    }
}
