use super::boxes::{BoxInput, BoxLayout, Edges, Joint, frame_float, group_end, joined, layout_box, natural_width, push_para};
use super::cache::has_page_number_fields;
use super::ctx::{Ctx, Joining};
use super::floats::{
    AnchoredFloat, AreaKind, FloatAnchor, LateFloats, ObjFrame, ObjectPlacement, WrapArea, anchor_floats, body_wraps, continued_exclusions,
    drawing_wrap, drawn_size, fitting, float_rect, floating, late_floats, left_out_objects, place_late, place_objects, rel_exclusions, wrap_area,
};
use super::notes::{DECOR_STORY, NoteBox, footnote_before, para_notes};
use super::page::{FrameColumn, PageBuilder, PageFrame, item_bottom};
use super::placed::Placed;
use super::table_flow::table_start_need;
use super::{
    Arc, Block, Counters, Document, HashMap, InlineObject, Level, LineEnd, Page, ParaLayout, Paragraph, Path, Rect, StoryRef, TextDirection,
    ViewMode, WrapText, outline, para,
};
#[cfg(test)]
use crate::WRAP_RELAYS;
use wordcraft_doc::para::Float;
use wordcraft_doc::props::TextFrame;

/// A body paragraph. One after a paragraph whose mark is hidden goes on from that one's last line,
/// as Word shows them, on one line (#3986): see [`Joint`].
pub(crate) fn place_para(ctx: &mut Ctx, pb: &mut PageBuilder, p: &Paragraph, block: usize, body_top: f32) {
    if place_page_text_frame(ctx, pb, p, block, body_top) {
        return;
    }
    let joint = pb.joint.take().filter(|j| !pb.web && j.next == block && j.page == pb.pages.len() && j.col == pb.col);
    let mark_hidden = ctx.mark_hidden(p, None);
    // The closing rule's room of the border group it ends, where it draws no box itself: what goes
    // on from its line leaves it below that.
    let rule_room = pb.rule_room();
    let closed = |pb: &PageBuilder| if pb.group_close.0.is_empty() { rule_room } else { 0.0 };
    // Nothing of it is shown: the place passes on to the paragraph after it.
    if mark_hidden && ctx.text_hidden(p, None) {
        place_para_alone(ctx, pb, p, block, body_top);
        pb.joint = joint.map(|mut j| {
            j.next = block + 1;
            j.below(None, closed(pb))
        });
        return;
    }
    let goes_on = joint.filter(|_| {
        p.section.is_none()
            && ctx.quiet_marks.binary_search(&block).is_err()
            && ctx.stacked_marks.binary_search(&block).is_err()
            && !ctx.doc.styles.resolve_para(&p.props).page_break_before
            && !ctx.doc.styles.resolve_para(&p.props).bidi
    });
    match goes_on {
        Some(j) => place_para_joined(ctx, pb, p, (block, body_top), j),
        None => place_para_alone(ctx, pb, p, block, body_top),
    }
    if mark_hidden {
        let path = Path::top(block);
        pb.joint = pb.pages.last().and_then(|page| {
            page.items.iter().rev().find_map(|it| match it {
                Placed::Lines { story: StoryRef::Body, path: at, para, l0, l1, x, y, turn: TextDirection::Horizontal, .. } if *at == path => {
                    let room = if *l1 >= para.lines.len() { Rooms::of(ctx, pb, block, para).bottom() } else { 0.0 };
                    let taken = goes_on.as_ref().filter(|j| (j.page, j.col) == (pb.pages.len(), pb.col));
                    Joint::after(para, (*l0, *l1), block, (*x, *y), room).map(|j| j.below(taken, closed(pb)))
                }
                _ => None,
            })
        });
        if let Some(j) = pb.joint.as_mut() {
            (j.page, j.col) = (pb.pages.len(), pb.col);
        }
    }
}

/// `p` going on from the last line of the paragraph before (`j`): its first line starts at that
/// line's top, beside that paragraph's text, with no space before and its list number counted
/// but not drawn; its space after and line spacing are its own (Word, #3986).
fn place_para_joined(ctx: &mut Ctx, pb: &mut PageBuilder, p: &Paragraph, (block, body_top): (usize, f32), j: Joint) {
    // The copy keeps the paragraph's revision, so the word being typed in it is found and its
    // layouts are reused from one pass to the next: the cache tells them apart by `Joining`.
    // The copy is not the body block, so `Flow::new` cannot tell it starts a chain: note the
    // counters here, before its label counts (#6593).
    if starts_chain(ctx, p, block) {
        ctx.chain_start = Some((block, ctx.counters.clone()));
        ctx.chain_table = None;
    }
    let mut q = p.clone();
    q.props.space_before = Some(0.0);
    q.props.space_before_lines = Some(0.0);
    q.props.space_before_auto = Some(false);
    let outer = ctx.joined.replace(Joining::new(q.rev, 0.0));
    let (gap, areas) = j.fit(ctx, &q, pb.col_w(), None);
    if gap > 0.0 {
        q.props.space_before = Some(gap);
        ctx.joined = Some(Joining::new(q.rev, gap));
    }
    pb.y = j.top;
    pb.prev = None;
    pb.unmark_block();
    pb.excl.extend(areas.iter().cloned());
    place_para_alone(ctx, pb, &q, block, body_top);
    ctx.joined = outer;
    Joint::unfit(&areas, &mut pb.excl);
    // The shared line is at least as tall as the first paragraph's, with its bottom border: what
    // follows starts below it.
    if (pb.pages.len(), pb.col) == (j.page, j.col) {
        pb.y = pb.y.max(j.bottom() + ctx.resolve_spaced(&q.props).space_after);
    }
}

/// A paragraph going on from the line of the one before (#3986) whose first line moves on to the
/// next column or page no longer shares that line: it is laid out as it is on its own there, its
/// list number drawn and its first-line indent and alignment its own.
fn unjoin(ctx: &mut Ctx, p: &Paragraph) {
    if let Some(j) = ctx.joined.as_mut().filter(|j| j.rev == p.rev) {
        j.shares = false;
    }
}

/// A body frame anchored to the page, placed at its page position. One with no vertical offset or
/// alignment (`<w:framePr w:wrap="around"/>` reads as page anchors at 0) stays where its
/// paragraph is, in the text flow, as Word lays it out (#10287). There it still takes the place
/// across its frame gives it ([`flow_frame_column`]).
fn place_page_text_frame(ctx: &mut Ctx, pb: &mut PageBuilder, p: &Paragraph, block: usize, body_top: f32) -> bool {
    // Read view's pages are reflowed columns as wide as the window, where a position on the
    // printed page means nothing: the frame stays in the text flow there, as in the continuous
    // views (#8533).
    if pb.web || ctx.opts.view == ViewMode::Read {
        return false;
    }
    let Some(fr) = ctx.doc.styles.resolve_para_in(&p.props, None).frame else { return false };
    if fr.h_anchor != "page" || fr.v_anchor != "page" {
        return false;
    }
    let float = frame_float(&fr);
    if fr.y.abs() < 0.01 && float.v_align.is_none() {
        let Some(column) = flow_frame_column(ctx, pb, &fr, &float) else { return false };
        pb.frame_column = Some(column);
        place_para_alone(ctx, pb, p, block, body_top);
        pb.frame_column = None;
        return true;
    }
    let initial_width = fr.w.unwrap_or_else(|| pb.col_w()).clamp(1.0, 1584.0);
    let label = ctx.next_label(p);
    let page = PageFrame { sect: pb.sect, margin_area: None, origin: (0.0, 0.0), number: pb.number, mirror: ctx.mirror };
    let height = |text: f32| fr.h.map_or(text, |h| if fr.h_exact { h } else { h.max(text) });
    // Each layout after the first counts its automatic equation numbers from where the first did.
    let eq_start = ctx.eq_count;
    let mut pl = ctx.para_labelled(p, initial_width, None, &[], 0.0, label.clone());
    // With no explicit width, fit the text before positioning an aligned frame on the page.
    let width = fr.w.map_or_else(|| natural_width(&pl).clamp(1.0, 1584.0), |_| initial_width);
    if (width - initial_width).abs() > 0.01 {
        pl = again(ctx, eq_start, |ctx| ctx.para_labelled(p, width, None, &[], 0.0, label.clone()));
    }
    let mut rect = float_rect(Some(page), (pb.col_x(), pb.col_w()), pb.y, width, height(pl.height), &float);
    let plain_top = pl.lines.first().map_or(0.0, |l| l.top);
    // Its floating objects, placed from the frame: its own text goes around them as their
    // wrapping says, as the body text after it does.
    // A frame placed from its height (aligned to the bottom or the middle) moves when its text
    // does, and its floats with it: laid out again until it stays put (a few times at most).
    let mut own = frame_float_areas(ctx, p, page, rect, width);
    let mut settled = own.is_empty();
    for _ in 0..MAX_FRAME_RELAYOUTS {
        if settled {
            break;
        }
        let excl = rel_exclusions(&own, rect.x, rect.y, 0.0);
        pl = again(ctx, eq_start, |ctx| ctx.para_labelled(p, width, None, &excl, 0.0, label.clone()));
        let moved = float_rect(Some(page), (pb.col_x(), pb.col_w()), pb.y, width, height(pl.height), &float);
        settled = (moved.y - rect.y).abs() < 0.01 && (moved.x - rect.x).abs() < 0.01;
        rect = moved;
        own = frame_float_areas(ctx, p, page, rect, width);
    }
    // Still moving (its text going back and forth around a float): the frame stays where it
    // ended up, and its text goes around the floats there. It is as tall as that text is, so the
    // body text after it keeps clear of all its lines.
    if !settled {
        let excl = rel_exclusions(&own, rect.x, rect.y, 0.0);
        pl = again(ctx, eq_start, |ctx| ctx.para_labelled(p, width, None, &excl, 0.0, label));
        rect.h = height(pl.height);
    }
    // A float above the first line (wrapped top and bottom) moves the text down in the frame, as
    // the flow's lead does: the lines start that much further below the frame's top.
    let lead = pl.lines.first().map_or(0.0, |l| (l.top - plain_top).max(0.0));
    let origin = (rect.x, rect.y + lead);
    let notes = para_notes(ctx.doc, p, &pl);
    let mut new_notes = Vec::new();
    for line in &pl.lines {
        new_notes.extend(notes_on_line(ctx, pb, line, &notes, &new_notes));
    }
    add_notes(pb, new_notes, &notes, pl.lines.last().map_or(0, |line| line.c1));
    let path = [block as u32];
    // Its pictures, shapes and text boxes go with it, in line with its text or floating from the
    // frame (a letterhead's logo in a frame, say, #8530).
    let at = ObjFrame { page: Some(page), col: (rect.x, width), para_y: rect.y, table_chr: None, pinned: None, late: None };
    let (behind, front) = place_objects(
        ctx,
        &ObjectPlacement {
            story: StoryRef::Body,
            path: &path,
            p,
            pl: &pl,
            lines: (0, pl.lines.len()),
            origin,
            at: &at,
            floats: &HashMap::new(),
            depth: 0,
        },
    );
    // As the flow adds a piece: behind the text at the front, the rest after it, its floating
    // objects raised over the text of the page laid out later.
    let mut items = Vec::new();
    push_para(&mut items, (StoryRef::Body, &path), &pl, (0, pl.lines.len()), origin, width, Edges::own(&pl, 0, pl.lines.len()));
    let raised = items.len()..items.len() + front.len();
    items.extend(front);
    add_items(pb, behind, items, raised);
    // The body text after the frame wraps around it as its wrap mode says, and around its
    // floating objects as theirs say.
    if let Some(area) = wrap_area(rect, &float, None) {
        pb.framed.push(area.0);
        pb.excl.push(area);
    }
    // They obstruct the page's top as the frame does: a page they reach into is not fresh.
    pb.framed.extend(own.iter().map(|a| a.0));
    pb.excl.extend(own);
    true
}

/// Whether the view lays the body out as one page as wide as the window (`PageBuilder::web`).
fn web_view(ctx: &Ctx) -> bool {
    matches!(ctx.opts.view, ViewMode::Web | ViewMode::Draft | ViewMode::Outline)
}

/// Whether body paragraph `p` is in a frame placed at its page position, out of the text flow
/// ([`place_page_text_frame`]): it takes no room in a keep-with-next chain. One with no vertical
/// offset or alignment stays in the flow, as does any frame in the web and reading views.
fn in_page_frame(ctx: &Ctx, p: &Paragraph) -> bool {
    !web_view(ctx)
        && ctx.opts.view != ViewMode::Read
        && ctx
            .doc
            .styles
            .resolve_para_in(&p.props, None)
            .frame
            .is_some_and(|fr| fr.h_anchor == "page" && fr.v_anchor == "page" && (fr.y.abs() >= 0.01 || frame_float(&fr).v_align.is_some()))
}

/// Where a page-anchored body frame that stays in the flow goes across: at its x offset or x
/// alignment, and as wide as it says (#10379). `None` for a frame that says neither.
fn flow_frame_column(ctx: &Ctx, pb: &PageBuilder, fr: &TextFrame, float: &Float) -> Option<FrameColumn> {
    let w = fr.w.map(|w| w.clamp(1.0, 1584.0));
    // Both kinds of page: the paragraph may move on to the next one.
    let x = (fr.x.abs() >= 0.01 || float.h_align.is_some()).then(|| {
        [1, 2].map(|number| {
            let page = PageFrame { sect: pb.sect, margin_area: None, origin: (0.0, 0.0), number, mirror: ctx.mirror };
            float_rect(Some(page), (pb.col_x(), pb.col_w()), pb.y, w.unwrap_or_else(|| pb.col_w()), 0.0, float).x
        })
    });
    (x.is_some() || w.is_some()).then_some(FrameColumn { x, w })
}

/// Most times a page-anchored framed paragraph is laid out again for its own floats' wrap areas:
/// a frame placed from its height can move each time its text does.
const MAX_FRAME_RELAYOUTS: usize = 4;

/// The wrap areas of the floating objects of `p`, a paragraph framed at `rect` (`width` wide) on
/// `page`: each placed as [`place_objects`] places it from the frame.
fn frame_float_areas(ctx: &mut Ctx, p: &Paragraph, page: PageFrame, rect: wordcraft_geom::Rect, width: f32) -> Vec<WrapArea> {
    let left_out = left_out_objects(ctx.doc, p, None, ctx.opts.show_hidden, ctx.hide_deleted);
    let mut areas = Vec::new();
    for (oi, o) in p.objects.iter().enumerate() {
        let Some((w, h, float)) = floating(o) else { continue };
        if left_out(oi) {
            continue;
        }
        let (w, h) = drawn_size(ctx, Some(&page), o, w, h, float);
        let r = float_rect(Some(page), (rect.x, width), rect.y, w, h, float);
        let outline = ctx.wrap_outline(o, (r.w, r.h));
        areas.extend(wrap_area(r, &drawing_wrap(ctx.doc, float), outline.as_deref().map(Vec::as_slice)));
    }
    areas
}
/// A closing mark before a continuous section takes no room after content. An otherwise empty
/// section starting a new page retains its paragraph line.
fn place_para_alone(ctx: &mut Ctx, pb: &mut PageBuilder, p: &Paragraph, block: usize, body_top: f32) {
    if !pb.web && ctx.quiet_marks.binary_search(&block).is_ok() {
        let follows_section = block.checked_sub(1).and_then(|i| ctx.doc.body.get(i)).and_then(|b| b.as_para()).is_some_and(|p| p.section.is_some());
        let section = pb.sect_idx;
        let own_page = pb.page().is_some_and(|page| page.section == section);
        // Word keeps the line when a new page's section contains only this mark.
        if p.section.is_some()
            && p.objects.is_empty()
            && (ctx.opts.show_hidden || !ctx.doc.styles.resolve_char(p.props.style.as_deref(), &p.mark).hidden)
            && !ctx.has_label(p)
            && (block == 0 || follows_section)
            && pb.at_top()
            && own_page
        {
            place_para_in_flow(ctx, pb, p, block, body_top);
            return;
        }
        // Its (empty) line stays where the text ended, even at the bottom of a full column.
        let (y, mut prev, bottom, content_bottom, at) = (pb.y, pb.prev.clone(), pb.bottom, pb.content_bottom, (pb.pages.len(), pb.col));
        // It takes no room, but it still takes the paragraph above's space after away when it
        // would before any other paragraph: a list item ends the automatic space after the item
        // above, a same-style one the contextual spacing (measured in Word, #3976). An empty
        // paragraph with a hidden mark is laid out as nothing at all (#3982).
        let closes_section = p.section.is_some() && (ctx.opts.show_hidden || !ctx.doc.styles.resolve_char(p.props.style.as_deref(), &p.mark).hidden);
        let mut y_left = y;
        let below_content = !pb.at_top();
        if closes_section
            && below_content
            && let Some(above) = prev.as_mut()
            && drops_space_after(above, &ctx.doc.styles.resolve_para(&p.props), ctx.has_label(p))
        {
            y_left -= above.2;
            above.2 = 0.0;
        }
        // As the last of a border group it closes the box of the member above, whose bottom rule
        // then takes its room here.
        let rule_room = pb.rule_room();
        let drawn = pb.page().map_or(0, |page| page.items.len());
        pb.bottom = f32::MAX / 4.0;
        place_para_in_flow(ctx, pb, p, block, body_top);
        pb.bottom = bottom;
        if (pb.pages.len(), pb.col) == at {
            if pb.group_close.0.is_empty() {
                y_left += rule_room;
            }
            // It is still the paragraph above for the next one's spacing: a mark of another style
            // keeps a same-style paragraph's space before after it (Word). What the mark left of the
            // space after above it (`y_left`) drops only as it would before the mark itself.
            // (Only a section's visible closing mark: a hidden empty paragraph is no paragraph at all.)
            let (style, labelled) = (ctx.doc.styles.resolve_para(&p.props).style, ctx.has_label(p));
            // Under a table (no paragraph above) it is the paragraph above all the same, with no
            // space after left above it (#11436).
            let prev = if closes_section {
                match prev {
                    Some((above, ctxl, after, after_auto, listed)) => {
                        Some((style.clone(), ctxl && above == style, after, after_auto && listed, labelled))
                    }
                    None if below_content => Some((style, false, 0.0, false, labelled)),
                    None => None,
                }
            } else {
                prev
            };
            (pb.y, pb.prev, pb.content_bottom) = (y_left, prev, content_bottom);
            if let Some(page) = pb.page() {
                strip_mark(page, drawn, true);
            }
        }
        return;
    }
    if !pb.web && ctx.stacked_marks.binary_search(&block).is_ok() {
        // A run of empty continuous-section marks uses each remaining line, but never starts a
        // new page just for a mark; later text starts there instead.
        let (y, prev, bottom, content_bottom, at) = (pb.y, pb.prev.clone(), pb.bottom, pb.content_bottom, (pb.pages.len(), pb.col));
        let drawn = pb.page().map_or(0, |page| page.items.len());
        pb.bottom = f32::MAX / 4.0;
        place_para_in_flow(ctx, pb, p, block, body_top);
        if pb.pages.len() == at.0 {
            pb.bottom = bottom;
        }
        if (pb.pages.len(), pb.col) == at && pb.y > bottom + 0.01 {
            (pb.y, pb.prev, pb.content_bottom) = (bottom.max(y), prev, content_bottom);
            if p.objects.is_empty()
                && let Some(page) = pb.page()
            {
                strip_mark(page, drawn, false);
            }
        }
        return;
    }
    place_para_in_flow(ctx, pb, p, block, body_top);
}

/// Remove the list label from a mark's lines; optionally keep its other drawing items.
fn strip_mark(page: &mut Page, drawn: usize, keep_others: bool) {
    let tail = page.items.split_off(drawn.min(page.items.len()));
    page.items.extend(tail.into_iter().filter_map(|item| match item {
        Placed::Lines { story, path, para, l0, l1, x, y, turn } if para.label.is_some() => {
            let mut bare = (*para).clone();
            bare.label = None;
            Some(Placed::Lines { story, path, para: Arc::new(bare), l0, l1, x, y, turn })
        }
        Placed::Lines { story, .. } if story == DECOR_STORY && !keep_others => None,
        line @ Placed::Lines { .. } => Some(line),
        other => keep_others.then_some(other),
    }));
}

/// How many times one body paragraph is laid out again for the page numbers of the later pages
/// it runs onto (#1352).
const MAX_PAGE_RELAYS: usize = 64;

/// Run `f`, a layout of a paragraph again, with the automatic equation numbers it counted from
/// (`eq_start`) the first time, and leave the count where it was: laying it out again doesn't
/// count its numbered equations twice.
pub(crate) fn again<T>(ctx: &mut Ctx, eq_start: u32, f: impl FnOnce(&mut Ctx) -> T) -> T {
    let now = std::mem::replace(&mut ctx.eq_count, eq_start);
    let out = f(ctx);
    ctx.eq_count = now;
    out
}

/// How many times one body paragraph's lines are broken again for the wrap areas of the later
/// columns and pages it runs onto (#1374).
const MAX_WRAP_RELAYS: usize = 64;

/// Run `f` with `map` as the field context's page map (`FieldCtx::page_from`), then take it back.
fn with_page_map<T>(ctx: &mut Ctx, map: &mut Vec<(usize, u32)>, f: impl FnOnce(&mut Ctx) -> T) -> T {
    ctx.fields.page_from = std::mem::take(map);
    let out = f(ctx);
    *map = std::mem::take(&mut ctx.fields.page_from);
    out
}

/// The room for a paragraph's borders in its group of paragraphs joined in one box: the top
/// border's above its first paragraph, the between border's above the others and the bottom
/// border's below its last.
#[derive(Clone, Copy)]
struct Rooms {
    /// Joined to the paragraph above, and to the one below.
    above: bool,
    below: bool,
    /// Its edges in its group.
    group: Edges,
    /// Its edges starting a page or column: a group ends with its page or column (Word), so a
    /// member starting one has its own top border.
    lone: Edges,
    /// The edges it starts with where it is now (`group` or `lone`).
    head: Edges,
}

impl Rooms {
    fn of(ctx: &Ctx, pb: &PageBuilder, block: usize, pl: &ParaLayout) -> Self {
        let above = joined(ctx, &ctx.doc.body, block, block.checked_sub(1), None, &|_| true);
        let below = joined(ctx, &ctx.doc.body, block, Some(block + 1), None, &|_| true);
        let (group, lone) = (Edges::grouped(pl, above, below).sharing(pl), Edges::grouped(pl, false, below).sharing(pl));
        let head = if above && pb.para_end.is_some_and(|(page, col, _)| (page, col) == (pb.pages.len(), pb.col)) { group } else { lone };
        Rooms { above, below, group, lone, head }
    }

    /// Its edges for `pl` laid out again (moved on from a line it shared, `unjoin`), starting in
    /// its group or on its own as before.
    fn relaid(self, pl: &ParaLayout) -> Self {
        let (group, lone) = (Edges::grouped(pl, self.above, self.below).sharing(pl), Edges::grouped(pl, false, self.below).sharing(pl));
        Rooms { group, lone, head: if self.head.joined[0] { group } else { lone }, ..self }
    }

    /// The room below its last line.
    fn bottom(&self) -> f32 {
        self.group.bottom
    }
}

/// The lines of a paragraph that go on one page, and what goes with them.
struct Fit {
    /// The end of the lines (exclusive).
    l1: usize,
    /// How the last line ends, if it forces a break.
    forced: Option<LineEnd>,
    /// A page break followed only by the paragraph mark: the mark's (empty) line stays on this
    /// page with the break, so nothing of the paragraph goes to the next page (Word).
    mark_with_break: bool,
    /// The empty mark closing a section before a new page stays on a full page without room for
    /// it: the footnotes are placed as if it weren't there (Word, #3974).
    mark_over: bool,
    /// The footnotes referenced on those lines.
    notes: Vec<NoteBox>,
}

/// A body paragraph being placed: its layout and what it was laid out for, which change as it is
/// laid out again for the columns and pages it runs onto.
struct Flow<'a> {
    p: &'a Paragraph,
    block: usize,
    body_top: f32,
    width: f32,
    label: Option<(String, Level)>,
    /// Where it was expected to start; floats anchored here are placed again if it starts elsewhere.
    guess: f32,
    /// The space before it that its layout (`pl`) was broken with: the declared space before
    /// until the flow settles what it really lays out, then that, so a later relay keeps a
    /// Top-and-Bottom object in it pushing the first line to the same place.
    space_applied: f32,
    excl_mark: usize,
    /// Where its automatic equation numbers start: each layout of it again counts from here.
    eq_start: u32,
    float_rects: HashMap<usize, AnchoredFloat>,
    pl: Arc<ParaLayout>,
    rel: Vec<para::Exclusion>,
    /// The page its fields were laid out for, and the width.
    laid_page: u32,
    laid_width: f32,
    /// The anchor paragraph's top (above its space before) the floats were placed from.
    anchor_y: f32,
    /// The pages this paragraph's fields are on after its first (`FieldCtx::page_from`), kept here
    /// and lent to the field context only while this paragraph itself is laid out, so footnotes,
    /// text boxes and headers laid out in between never see it (#1352).
    page_map: Vec<(usize, u32)>,
    /// How many times it was laid out again for a later page (bounded: a paragraph over hundreds
    /// of pages keeps the last number it got), and for the wrap areas of a later column (#1374).
    page_relays: usize,
    wrap_relays: usize,
    /// The first line not placed yet.
    l0: usize,
    /// Its floats anchored on a later page or column than its first piece (#4250).
    late: LateFloats,
    /// Whether the floats past the first piece were checked ([`Flow::recheck_late`]), and those
    /// it held back.
    rechecked: bool,
    forced: Vec<usize>,
    /// The space before it at the top of the piece being placed (a paragraph starting with a page
    /// break has it on the new page): late floats there are positioned from above it.
    space_here: f32,
    /// The page and column it started on, if nothing was above it there but its own space before:
    /// moving its first line on from there would leave that page or column empty (#7468).
    fresh_at: Option<(usize, usize)>,
}

impl<'a> Flow<'a> {
    /// [`PageBuilder::fresh`] for this paragraph's text, which its negative indents take past the
    /// column's edges: the first line's indent while it is still to place, the other lines'
    /// indent while lines after the first are, on the physical sides the paragraph's direction
    /// puts them.
    fn fresh(&self, pb: &PageBuilder) -> bool {
        let rp = &self.pl.rp;
        let first = rp.indent_left + rp.indent_first;
        let leading = match (self.l0 == 0, self.pl.lines.len() > 1) {
            (true, true) => rp.indent_left.min(first),
            (true, false) => first,
            (false, _) => rp.indent_left,
        };
        let (leading, trailing) = ((-leading).max(0.0), (-rp.indent_right).max(0.0));
        pb.fresh(if rp.bidi { (trailing, leading) } else { (leading, trailing) })
    }
    fn new(ctx: &mut Ctx, pb: &mut PageBuilder, p: &'a Paragraph, (block, body_top): (usize, f32)) -> Self {
        let width = pb.col_w();
        // Floating objects anchored here join the page's wrap areas before the text is laid out; if
        // the paragraph then starts somewhere else (another column or page, or contextual spacing
        // drops its space before), they are placed again there.
        // Spacing in lines is a line of the section's grid, as the paragraph will be laid out.
        let rp = ctx.resolve_spaced(&p.props);
        let space_before = rp.space_before;
        let excl_mark = pb.excl.len();
        let guess = pb.y + space_before;
        if starts_chain(ctx, p, block) {
            ctx.chain_start = Some((block, ctx.counters.clone()));
            ctx.chain_table = None;
        }
        let label = ctx.next_label(p);
        let eq_start = ctx.eq_count;
        let (float_rects, pl, rel, late) =
            anchor_floats(ctx, pb, FloatAnchor { p, block, y0: guess, before: space_before, excl_mark, label: &label, place: true }, &[]);
        Flow {
            p,
            block,
            body_top,
            width,
            label,
            guess,
            space_applied: space_before,
            excl_mark,
            eq_start,
            float_rects,
            pl,
            rel,
            laid_page: pb.number,
            laid_width: pb.col_w(),
            anchor_y: pb.y,
            page_map: Vec::new(),
            page_relays: 0,
            wrap_relays: 0,
            l0: 0,
            late: LateFloats::new(&late),
            rechecked: false,
            forced: Vec::new(),
            space_here: 0.0,
            fresh_at: None,
        }
    }

    /// Whether moving the paragraph on from here would leave nothing behind: at the top of a fresh
    /// column, or, for its first line, below nothing but its own space before (#7468). Its first
    /// line then stays and overflows, as in Word, instead of leaving a blank page.
    fn fresh_start(&self, pb: &PageBuilder) -> bool {
        self.fresh(pb) || (self.l0 == 0 && self.fresh_at == Some((pb.pages.len(), pb.col)))
    }

    fn n(&self) -> usize {
        self.pl.lines.len()
    }

    /// Place the floats and lay the paragraph out again from `y0`, `before` the space before it,
    /// leaving those in `force` for a later piece.
    fn reanchor(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder, (y0, before): (f32, f32), force: &[usize]) {
        let (rects, pl, rel, late) = again(ctx, self.eq_start, |ctx| {
            anchor_floats(
                ctx,
                pb,
                FloatAnchor { p: self.p, block: self.block, y0, before, excl_mark: self.excl_mark, label: &self.label, place: true },
                force,
            )
        });
        (self.float_rects, self.pl, self.rel) = (rects, pl, rel);
        self.late = LateFloats::new(&late);
        self.space_applied = before;
        (self.laid_page, self.laid_width) = (pb.number, pb.col_w());
    }

    /// Lay the paragraph out again around the wrap areas `rel`, with its fields on their pages.
    fn relay(&mut self, ctx: &mut Ctx, rel: &[para::Exclusion]) -> Arc<ParaLayout> {
        let (p, width, eq_start, label, space_before) = (self.p, self.laid_width, self.eq_start, &self.label, self.space_applied);
        with_page_map(ctx, &mut self.page_map, |ctx| again(ctx, eq_start, |ctx| ctx.para_labelled(p, width, None, rel, space_before, label.clone())))
    }

    /// The space before the paragraph, after the one between it and the previous paragraph is
    /// settled: same-style contextual spacing removes it, or subtracts the previous paragraph's
    /// after-space from the merged gap (ISO/IEC 29500-1 §17.3.1.9).
    fn gap_before(&self, ctx: &Ctx, pb: &mut PageBuilder, broke_before: bool) -> f32 {
        let mut before = self.pl.rp.space_before;
        let prev_para = pb.prev.clone();
        // At the top of a page, measured in Word for Windows: no space before after a paragraph that
        // ended with a page break, nor (from Word 2013's layout, compatibility mode 15) for a page
        // break before; a section break or, in older modes, a page break before keeps it.
        let after_break_mark = std::mem::take(&mut pb.after_break_mark);
        // The top of a continuous section mid-page right under the paragraph above: the gap between
        // them is settled as anywhere else (Word: same-style contextual spacing drops it).
        // (Not a quiet mark: it takes no room, so it moves no top; the paragraph after it settles the gap.)
        // shortcut: not when that mark is alone in its section and the space after above it is not
        // zero: the space stays, as before. Settle it here once Word's gap for that shape is measured.
        let under_prev = pb.at_top() && !self.fresh(pb) && pb.col == 0 && pb.prev_at_top && ctx.quiet_marks.binary_search(&self.block).is_err();
        if pb.at_top() && (after_break_mark || (broke_before && ctx.doc.settings.effective_compat_mode() >= 15)) {
            before = 0.0;
        } else if pb.at_top()
            && !under_prev
            && !ctx.doc.settings.sum_paragraph_spacing
            && let Some((_, _, after, _, _)) = &prev_para
        {
            // After a page break before or a section break the space between the paragraphs is
            // still counted as one: the previous paragraph's space after (left on its page) comes
            // off the space before here (Word: 24 pt before after 10 pt after leaves 14 pt).
            before = (before - after.max(0.0)).max(0.0);
        }
        if let Some(prev) = pb.prev.take()
            && (!pb.at_top() || under_prev)
        {
            before = self.merge_gap(ctx, pb, before, prev);
            // The space after above came off: the section, and its lines between columns, start
            // that much higher, every column of it.
            if under_prev && pb.y < pb.top {
                // Balanced columns end as far below the new top, or at the page bottom if nearer
                // (a mark being placed with no bottom stays as it is).
                if let Some((page, h)) = pb.balance
                    && page + 1 == pb.pages.len()
                    && pb.bottom <= pb.top + h + 0.01
                {
                    pb.bottom = pb.bottom.min(pb.y + h);
                }
                (pb.top, pb.max_y) = (pb.y, pb.y);
                pb.open_column_lines(self.block);
            }
        }
        // Automatic spacing: none at the top of the document.
        if self.pl.rp.before_auto && self.block == 0 {
            before = 0.0;
        }
        // An empty paragraph after a document's leading table, placed floating on this page, has no
        // space before (Word's PDFs: 0 pt and 12 pt before put the text after it at the same place).
        // Only that shape is observed: later pages and columns keep theirs.
        if self.block == 1
            && self.fresh(pb)
            && !pb.web
            && pb.pages.last().is_some_and(|pg| pg.float_tables.contains(&Path::top(0)))
            && only_markers(self.p, 0..self.p.text.len())
        {
            before = 0.0;
        }
        before
    }

    /// `before`, the space before the paragraph, with the previous paragraph (`prev`) taken into account.
    fn merge_gap(&self, ctx: &Ctx, pb: &mut PageBuilder, before: f32, prev: (String, bool, f32, bool, bool)) -> f32 {
        let (style, contextual, after, after_auto, listed) = prev;
        let (after_kept, before) = settle_gap(
            &PrevGap { style, contextual, after, after_auto, listed },
            before,
            &self.pl.rp,
            self.label.is_some(),
            ctx.doc.settings.sum_paragraph_spacing,
        );
        if after_kept == 0.0 && after != 0.0 {
            pb.y -= after;
        }
        before
    }

    /// Keep lines together: if it doesn't fit but would on an empty column, move it. Keep with
    /// next alone moves a paragraph only when it would fit here by itself (Word for Windows): one
    /// that doesn't breaks as usual, its last lines going over with the next paragraph. Returns
    /// the space before applied (`before`, or what is left of it at the top of the next column).
    /// (Its last line's text has to fit, not the leading below it, as in the line loop. Nor, as
    /// there, with a note on the page; with a footnote in the paragraph, no paragraph kept with it
    /// may hang either.)
    /// A paragraph holding a page or column break isn't kept with the next: that one starts after
    /// the break wherever this goes, so moving it would only leave its page empty (#6919).
    fn keep_together(&self, ctx: &mut Ctx, pb: &mut PageBuilder, rooms: &mut Rooms, before: f32) -> f32 {
        let rp = &self.pl.rp;
        let keep_next = rp.keep_next && (pb.web || !holds_break(&self.pl));
        if !(rp.keep_lines || keep_next) {
            return before;
        }
        // A terminal page-break mark stays with the break and draws no bottom border there.
        let break_mark = !pb.web && ends_in_break_mark(self.p, &self.pl);
        // The group it ends on the line it shares closes below that line (`Self::emit`).
        let rule = if self.shares_group_line(0, *rooms) && !rooms.below && self.n() <= 1 { pb.rule_room() } else { 0.0 };
        let height = self.pl.height + rooms.head.top + if break_mark { 0.0 } else { rooms.bottom().max(rule) };
        // It fits by itself where its last line does, that line's leading past its text in the bottom
        // margin (Word moves a kept double-spaced caption whose text ends above the margin), and with
        // its group's bottom border room as the line loop takes it (`end_room`).
        let noted = self.pl.lines.last().is_some_and(|l| footnote_before(ctx.doc, &para_notes(ctx.doc, self.p, &self.pl), l.c1));
        let hang = |room: f32| if noted { 0.0 } else { room };
        let here = hang(if pb.notes.is_empty() { pb.hang_room() } else { 0.0 });
        let own = self.pl.height + rooms.head.top + if break_mark { 0.0 } else { end_room(&self.pl) };
        let alone = |room: f32| own - line_hang(&self.pl, self.n().saturating_sub(1), room);
        // A paragraph closing a section that the next one starts on a new page keeps with
        // nothing: what follows is not on this page (Word ignores Keep with next there; measured for a next-page break, odd and even by analogy).
        let new_page = pb.next_starts_page;
        let closes_page = new_page && self.p.section.is_some();
        // Nor does Keep with next move it alone: `next_first_line` gives an empty one no room (#3934).
        if !(rp.keep_lines || (!closes_page && pb.y + alone(here) <= pb.bottom + 0.01)) {
            return before;
        }
        // Nor does one ending in a page break, or before a paragraph starting a new page: what
        // follows starts on the next page. The document's last paragraph keeps with nothing, its
        // last line hanging as any other's.
        let chain = keep_next && !closes_page && !break_mark && !nothing_kept_after(ctx, self.block);
        // (Against the whole column: balanced columns grow to hold it.)
        let room = pb.next_room(self.body_top);
        // The space after it comes between the two, settled with the next one's space before (or
        // above a table).
        let need = |ctx: &mut Ctx, chain: bool, hang_room: f32| {
            if !chain {
                return alone(hang_room);
            }
            let prev = PrevGap::of(rp, self.label.is_some());
            // The whole chain, not just its next eight paragraphs: one that fits on a page
            // moves over whole rather than leaving its first paragraph at the bottom (#6593
            // review).
            let next = next_first_line(ctx, self.block, self.laid_width, prev, new_page, &mut ctx.counters.clone(), (room, hang_room));
            (height + next).max(alone(hang_room))
        };
        // With the 0.01 pt of slack the other fit checks take. Balancing from Word 2013's layout
        // keeps the lines and the next paragraph together at the top of a column too (#6821).
        let mut need_here = need(ctx, chain, here);
        if pb.y + need_here <= pb.bottom + 0.01 || (self.fresh(pb) && !Self::strict_widow_control(ctx, pb)) {
            return before;
        }
        // Its last line's leading hangs there as that page or column lets it.
        let there = hang(pb.next_hang_room(self.body_top));
        let mut need_there = need(ctx, chain, there);
        // A chain too long for any page is not carried over: it breaks at the page bottom, and
        // only keep lines together still moves the paragraph (#6593). One that needs more than a
        // whole page from here is that long, without walking back to where it starts.
        if chain && !self.fresh(pb) && (need_there > room + 0.01 || chain_overflows(ctx, self.block, self.laid_width, new_page, (room, there))) {
            if !rp.keep_lines {
                return before;
            }
            (need_here, need_there) = (alone(here), alone(there));
            if pb.y + need_here <= pb.bottom + 0.01 {
                return before;
            }
        }
        // There it starts its border group anew, with its own top border, also when it goes on
        // from a line it shares here (`unjoin`: there it shares none).
        let head = Edges::grouped(&self.pl, false, rooms.below).top - rooms.head.top;
        if need_there + head <= room + 0.01 {
            pb.advance(self.block, self.body_top);
            rooms.head = rooms.lone;
            unjoin(ctx, self.p);
            pb.y += rp.space_before.min(0.0);
            return rp.space_before.min(0.0);
        }
        before
    }

    /// Balancing from Word 2013's layout, a paragraph that was moved to the top of a column by
    /// the lines before it (not by `keep_together`) keeps its lines, or itself with the next
    /// paragraph, together there too: asks again, and places the paragraph's floats again where it
    /// ends up (#6821).
    fn keep_again(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder, rooms: &mut Rooms) {
        while self.l0 == 0 && (self.pl.rp.keep_lines || self.pl.rp.keep_next) && self.fresh(pb) && Self::strict_widow_control(ctx, pb) {
            let (col, pages) = (pb.col, pb.pages.len());
            let before = self.keep_together(ctx, pb, rooms, 0.0);
            if (pb.col, pb.pages.len()) == (col, pages) {
                break;
            }
            // Reflow before testing the new column: wraps can change the paragraph's height.
            let y0 = pb.y;
            self.reanchor(ctx, pb, (y0, before), &[]);
            self.anchor_y = y0 - before;
            (self.rechecked, self.forced) = (false, Vec::new());
        }
    }

    /// The lines going into a new column (or page) were broken around the wrap areas where the
    /// paragraph started: break them again around this column's (the lines before stay as they
    /// were, and so do the paragraph's own floating objects), when they differ (#1374).
    fn relay_wrap(&mut self, ctx: &mut Ctx, pb: &PageBuilder) {
        if self.l0 == 0 || pb.web || self.wrap_relays >= MAX_WRAP_RELAYS {
            return;
        }
        let Some((resume, t)) = self.pl.lines.get(self.l0).map(|l| (l.start, l.top)) else { return };
        let here = continued_exclusions(&self.rel, &body_wraps(ctx, pb), pb.col_x(), pb.y, t, self.laid_width);
        if here == self.rel {
            return;
        }
        self.wrap_relays += 1;
        ctx.fields.page = self.laid_page;
        #[cfg(test)]
        WRAP_RELAYS.with(|c| c.set(c.get() + 1));
        let relaid = self.relay(ctx, &here);
        // Only if the rest still starts at the same line, at the same height (an outline
        // reaching above it could move the lines before down, and the column's areas with them).
        if let Some(k) = relaid.lines.iter().position(|l| l.start == resume)
            && relaid.lines.get(k).is_some_and(|l| (l.top - t).abs() < 0.01)
        {
            (self.pl, self.rel, self.l0) = (relaid, here, k);
        }
    }

    /// Page fields in the lines going onto a new page show that page's number: lay the
    /// paragraph out again with the fields from there on on this page (the lines before stay as
    /// they were, so the line the rest starts with is still there), breaking the rest again for
    /// the new results' widths (#1352). Only a paragraph with page fields pays for this.
    fn relay_pages(&mut self, ctx: &mut Ctx, pb: &PageBuilder) {
        if self.l0 == 0 || !self.pl.has_page_fields || pb.web || self.page_relays >= MAX_PAGE_RELAYS {
            return;
        }
        let Some(resume) = self.pl.lines.get(self.l0).map(|l| l.start) else { return };
        if self.page_map.last().map_or(self.laid_page, |e| e.1) == pb.number || !has_page_number_fields(self.p) {
            return;
        }
        self.page_relays += 1;
        self.page_map.push((resume, pb.number));
        ctx.fields.page = self.laid_page;
        let rel = self.rel.clone();
        let relaid = self.relay(ctx, &rel);
        match relaid.lines.iter().position(|l| l.start == resume) {
            Some(k) => (self.pl, self.l0) = (relaid, k),
            None => {
                self.page_map.pop();
            }
        }
    }

    /// The lines from `l0` that go on this page (`lead`: the room above the first line, from a
    /// float pushing it down or its border; `bottom_room`: its bottom border's, which the last
    /// line takes along), with the footnotes on them.
    fn fit_lines(&self, ctx: &mut Ctx, pb: &PageBuilder, notes: &[(usize, u32)], (lead, bottom_room): (f32, f32)) -> Fit {
        let (pl, n, l0) = (&self.pl, self.n(), self.l0);
        let first_top = pl.lines.get(l0).map_or(0.0, |f| f.top);
        let mut fit = Fit { l1: l0, forced: None, mark_with_break: false, mark_over: false, notes: Vec::new() };
        // Worked out only for a last line on a page with notes.
        let mut after_on_page: Option<f32> = None;
        while let Some(l) = pl.lines.get(fit.l1) {
            let line_notes = notes_on_line(ctx, pb, l, notes, &fit.notes);
            let limit = notes_limit(pb, &fit.notes, &line_notes);
            let free = pb.notes.is_empty() && fit.notes.is_empty() && line_notes.is_empty();
            let band = if fit.l1 + 1 == n { bottom_room } else { 0.0 };
            let bottom = pb.y + lead + (l.top + l.height - first_top) + band;
            // On a page with footnotes the paragraph's last line keeps its space after clear of
            // the separator (Word): if the space doesn't fit, the line goes to the next page (and,
            // with widow control, one more with it). Without notes the space after may run past
            // the bottom margin as usual.
            let tail = if !free && fit.l1 + 1 == n {
                *after_on_page.get_or_insert_with(|| space_after_kept(ctx, self.block, &pl.rp, self.label.is_some()))
            } else {
                0.0
            };
            // The line fits when its text does: the extra leading of multiple spacing may hang
            // into the bottom margin (Word; see `line_hang`).
            let hang = line_hang(pl, fit.l1, if free { pb.hang_room() } else { 0.0 });
            let over = bottom + tail - hang > limit + 0.01;
            let split = bottom > limit + 0.01 && notes_split(pb, (&fit.notes, &line_notes), bottom);
            if over && fit.l1 > l0 && !split {
                break;
            }
            let kept_over = over && fit.l1 == l0 && !self.fresh_start(pb) && !split;
            if kept_over && !self.stays_at_bottom(pb, l) {
                break;
            }
            // Kept without room and not a break: the empty mark closing the section (#3974). A
            // mark that draws something (a list label, shading or borders) keeps the room it takes.
            let draws = self.label.is_some() || pl.rp.shading.is_some() || pl.rp.borders.is_some();
            fit.mark_over |= kept_over && !draws && !matches!(l.end, LineEnd::PageBreak | LineEnd::ColumnBreak);
            fit.notes.extend(line_notes);
            fit.l1 += 1;
            if self.ends_page(pb, l, &mut fit) || split {
                break;
            }
        }
        fit
    }

    /// Whether the line (the paragraph's line `l0`) may overflow the page: one holding nothing but
    /// a page or column break, with text after it in the paragraph, stays at the bottom of the
    /// page even when it doesn't fit (it only ends the page, and moving it would leave a blank
    /// page behind it, as in Word), and so does an empty paragraph closing a section before a new
    /// page (measured in Word: it stays on a full page instead of starting one of its own).
    /// Measured in Word: a paragraph of only a page break is an ordinary line, and when its mark's
    /// text doesn't fit it goes to the next page, blank page and all.
    fn stays_at_bottom(&self, pb: &PageBuilder, l: &para::Line) -> bool {
        let p = self.p;
        let mark_only_after =
            l.end == LineEnd::PageBreak && self.pl.lines.get(self.l0 + 1..).is_some_and(|rest| rest.iter().all(|m| only_markers(p, m.start..m.stop)));
        let only_break = matches!(l.end, LineEnd::PageBreak | LineEnd::ColumnBreak)
            && !mark_only_after
            && p.text
                .get(l.start..l.stop)
                .is_some_and(|t| t.chars().all(|c| matches!(c, wordcraft_doc::para::PAGE_BREAK | wordcraft_doc::para::COLUMN_BREAK)));
        only_break || (pb.next_starts_page && p.section.is_some() && p.text.is_empty())
    }

    /// Whether the line (just taken, `fit.l1` is after it) forces a break, noted in `fit`.
    fn ends_page(&self, pb: &PageBuilder, l: &para::Line, fit: &mut Fit) -> bool {
        if !matches!(l.end, LineEnd::PageBreak | LineEnd::ColumnBreak) || pb.web {
            return false;
        }
        fit.forced = Some(l.end);
        let mark_follows = self.pl.lines.get(fit.l1).is_some_and(|m| only_markers(self.p, m.start..m.stop));
        if l.end == LineEnd::PageBreak && fit.l1 + 1 == self.n() && mark_follows {
            fit.l1 += 1;
            fit.mark_with_break = true;
        }
        true
    }

    /// Keep with next for the end of a paragraph begun in an earlier column (#6829): in columns
    /// being balanced, the piece holding its last line must leave room below for the next
    /// paragraph to start (as [`Self::keep_together`] asks of a paragraph's start), or its last
    /// lines (two under widow/orphan control) go over with that paragraph, as in Word. All of
    /// them going over returns `l0`, and the caller moves on even from a column's top: the
    /// balancing pass then runs onto another page and the columns are tried taller. Nothing
    /// moves in the full-height pass that is the balancing's fallback, nor when the paragraph's
    /// tail and the next paragraph's start could not fit a full column.
    fn kept_tail_end(&self, ctx: &mut Ctx, pb: &PageBuilder, rooms: Rooms, fit: &Fit) -> usize {
        let (rp, n, l0) = (&self.pl.rp, self.n(), self.l0);
        // Not in the full-height fallback pass, which must keep the original layout.
        let column = pb.uncapped_bottom() - pb.top;
        let balancing = pb.balance.is_some_and(|(page, h)| page + 1 == pb.pages.len() && h + 0.01 < column);
        // A paragraph closing a section never shares its column with the next section's first block (#9206).
        if l0 == 0 || fit.l1 < n || fit.forced.is_some() || !rp.keep_next || self.p.section.is_some() || !balancing || pb.web {
            return fit.l1;
        }
        let (Some(first), Some(last)) = (self.pl.lines.get(l0), self.pl.lines.last()) else { return fit.l1 };
        let tail = last.top + last.height - first.top + rooms.bottom();
        let prev = PrevGap::of(rp, self.label.is_some());
        let need = tail + next_first_line(ctx, self.block, self.laid_width, prev, pb.next_starts_page, &mut ctx.counters.clone(), (column, 0.0));
        // A need no column can hold is left alone, as `keep_together` leaves it.
        if pb.y + need <= pb.bottom + 0.01 || need > column + 0.01 {
            return fit.l1;
        }
        let mut l1 = n.saturating_sub(if rp.widow_control { 2 } else { 1 }).max(l0);
        // A row (text both sides of a floating object) stays together (`settled_end`).
        while l1 > l0 && self.pl.lines.get(l1).is_some_and(|l| l.beside) {
            l1 -= 1;
        }
        l1
    }

    /// The end of the lines on this page after widow/orphan control, and keeping the rows beside
    /// floating objects together.
    /// Also says whether, balancing from Word 2013's layout, widow/orphan control alone moved every
    /// line back (the next column has them, #6821).
    fn settled_end(&self, ctx: &Ctx, pb: &PageBuilder, fit: &Fit) -> (usize, bool) {
        let (n, l0, mut l1) = (self.n(), self.l0, fit.l1);
        // Widow/orphan control (2-line minimum at either end). Balancing the columns of a
        // section's last page from Word 2013's layout (compatibility mode 15) applies it at the
        // top of a column too, where moving on is no loss, and never leaves one line of a
        // paragraph that goes on in the next column, even when the paragraph began in an earlier
        // one (#6821).
        let strict = Self::strict_widow_control(ctx, pb);
        if fit.forced.is_none() && l1 < n && self.pl.rp.widow_control && n >= 2 {
            if l1 - l0 == 1 && l0 == 0 && (!self.fresh(pb) || strict) {
                l1 = l0; // orphan: move the first line to the next page
            } else if n - l1 == 1 && (l1 - l0 >= 3 || (l0 > 0 && l1 - l0 >= 2)) {
                l1 -= 1; // widow: take one more line along
            } else if n - l1 == 1 && l0 == 0 && l1 - l0 == 2 && (!self.fresh(pb) || strict) {
                // Neither split of a three-line paragraph is allowed (two and a widow, or an
                // orphan and two): it moves whole, as in Word.
                l1 = l0;
            }
            // One line of a continued paragraph, with more after it (what was left of two lines
            // after the widow line went along included): the rest moves with it.
            if strict && l0 > 0 && l1 - l0 == 1 && l1 < n {
                l1 = l0;
            }
        }
        let moved_on = strict && fit.l1 > l0 && l1 == l0;
        // A row (text both sides of a floating object) stays together.
        while l1 > l0 && l1 < n && self.pl.lines.get(l1).is_some_and(|l| l.beside) {
            l1 -= 1;
        }
        (l1, moved_on)
    }

    /// Whether the columns of this page are being balanced (`balance_columns`) and the document
    /// has Word 2013's layout: Word then keeps the lines of a paragraph together that widow or
    /// orphan control would split, at the top of a column as anywhere (#6821). Before compatibility
    /// mode 15 it splits them.
    fn strict_widow_control(ctx: &Ctx, pb: &PageBuilder) -> bool {
        ctx.doc.settings.effective_compat_mode() >= 15 && !pb.relaxed && pb.balance.is_some_and(|(page, _)| page + 1 == pb.pages.len())
    }

    /// Nothing fits on this page: move to the next column or page, and place the floats again
    /// there if this is the paragraph's start.
    fn move_on(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder, rooms: &mut Rooms) {
        pb.advance(self.block, self.body_top);
        if self.l0 == 0 {
            rooms.head = rooms.lone;
            unjoin(ctx, self.p);
            let y0 = pb.y;
            self.reanchor(ctx, pb, (y0, 0.0), &[]);
            self.anchor_y = y0;
            // Its floats are checked again on the new page.
            (self.rechecked, self.forced) = (false, Vec::new());
        }
    }

    /// Whether the lines from `l0` on start on the last line of the paragraph before, in its border group.
    fn shares_group_line(&self, l0: usize, rooms: Rooms) -> bool {
        l0 == 0 && rooms.above && self.pl.shares_line()
    }

    /// Put the lines `l0..fit.l1` on the page, with their notes, objects and line numbers.
    fn emit(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder, rooms: Rooms, (lead, fit, notes): (f32, Fit, &[(usize, u32)])) {
        let (l0, l1, n) = (self.l0, fit.l1, self.n());
        if fit.mark_over && !pb.web {
            pb.mark_floor = Some(pb.body_floor());
        }
        add_notes(pb, fit.notes, notes, self.pl.lines.get(l1.saturating_sub(1)).map_or(0, |l| l.c1));
        // Mirror indents: on an even (left-hand) page the inside indent is on the right, so the
        // paragraph's lines (broken for the same width) move over by the indents' difference.
        let x = pb.col_x() + mirror_shift(&self.pl.rp, pb.number, pb.web);
        let y = pb.y + lead;
        // Notes that no longer fit below the text (a long one, or the rest of one continued from
        // the page before) get what's left under it and continue on the next page.
        if !pb.notes.is_empty()
            && !pb.web
            && !fit.mark_over
            && let Some(placed_bottom) = item_bottom(y, &self.pl, l0, l1)
            && placed_bottom > pb.bottom + 0.01
        {
            pb.bottom = pb.body_floor().max(placed_bottom).min(pb.orig_bottom);
        }
        let mut items = Vec::new();
        let mut edges = Edges {
            top: if l0 == 0 { rooms.head.top } else { 0.0 },
            bottom: if l1 >= n { rooms.bottom() } else { 0.0 },
            joined: [l0 == 0 && rooms.head.joined[0], l1 >= n && rooms.below],
            ..rooms.head
        };
        if l0 == 0
            && rooms.above
            && let Some((page, col, end)) = pb.para_end
            && page == pb.pages.len()
            && col == pb.col
        {
            edges.up = (y - edges.top - end).max(0.0);
        }
        let end = push_para(&mut items, (StoryRef::Body, &[self.block as u32]), &self.pl, (l0, l1), (x, y), self.width, edges);
        // A paragraph all on the line it shares (#3986) drew no box (`push_para`): that line shows the
        // box of the paragraph before. Nor did one laid out as nothing, its borders dropped (its mark
        // hidden and its text empty or hidden, #3982). Of that one's group, it goes on in its box,
        // keeping its end and its pending close (and ends it below, ending the group); else the next
        // member draws its own top border.
        let shared = l0 == 0 && l1 <= 1 && self.pl.shares_line();
        let boxed = self.pl.rp.borders.is_some() && !shared;
        // A shared line taller than that paragraph's stretches the box, its shading under the text.
        if self.shares_group_line(l0, rooms)
            && let Some(first) = self.pl.lines.first()
        {
            items.splice(0..0, pb.stretch_group(y + first.height));
            // A paragraph that goes on elsewhere leaves its box open here, as any that splits.
            if l1 < n {
                pb.group_close.0.clear();
            }
        }
        if boxed {
            pb.para_end = Some((pb.pages.len(), pb.col, end));
            pb.group_close = if l1 >= n && rooms.below { group_end(&self.pl, x, self.width, end) } else { (Vec::new(), end) };
        } else if !rooms.above {
            (pb.para_end, pb.group_close) = (None, (Vec::new(), end));
        } else {
            // What closes the box comes after this: no gap between the two for justified alignment.
            pb.unmark_block();
        }
        // Late floats whose anchor line came here after all are placed with these lines.
        self.late.piece = (pb.pages.len(), pb.col);
        if !pb.web && !self.late.placed.is_empty() {
            let top = if l0 == 0 { self.anchor_y } else { y - self.space_here };
            self.place_due(ctx, pb, 0..l1, top);
        }
        self.space_here = 0.0;
        // Pictures, shapes and text boxes in these lines (web view: floats placed by this piece).
        let at = ObjFrame {
            page: Some(PageFrame { sect: pb.sect, margin_area: None, origin: (0.0, 0.0), number: pb.number, mirror: ctx.mirror }),
            col: (x, self.width),
            para_y: if pb.web { y } else { self.anchor_y },
            table_chr: None,
            pinned: None,
            late: Some(&self.late),
        };
        let (behind, front) = place_objects(
            ctx,
            &ObjectPlacement {
                story: StoryRef::Body,
                path: &[self.block as u32],
                p: self.p,
                pl: &self.pl,
                lines: (l0, l1),
                origin: (x, y),
                at: &at,
                floats: &self.float_rects,
                depth: 0,
            },
        );
        self.late.drew();
        let raised = items.len()..items.len() + front.len();
        items.extend(front);
        // A paragraph mark kept with a closing page break (`ends_page` took it along) is drawn
        // on the break's line in Word: its own line takes no number.
        let break_mark = (fit.mark_with_break && l1 == n).then(|| l1.saturating_sub(1));
        items.extend(line_numbers(ctx, pb, &self.pl, (l0, l1), y, break_mark));
        add_items(pb, behind, items, raised);
        if let (Some(f), Some(l)) = (self.pl.lines.get(l0), self.pl.lines.get(l1 - 1)) {
            pb.y = y + (l.top + l.height - f.top);
            pb.content_bottom = pb.content_bottom.max(pb.y);
            if l0 == 0 && l1 == n {
                self.wrap_drop_cap(pb, f, x, y);
            }
        }
        if !boxed && rooms.above && !rooms.below {
            pb.close_group();
        }
        self.l0 = l1;
    }

    /// A short paragraph ends before its dropped initial does (#7934). Keep the remaining
    /// height from `hang_drop_cap` clear without pushing the following paragraph below it.
    fn wrap_drop_cap(&self, pb: &mut PageBuilder, first: &para::Line, x: f32, y: f32) {
        let Some((_, lines, width)) = self.pl.drop_cap else { return };
        let bottom = y + (self.pl.height - first.top);
        if width <= 0.0 || self.n() >= usize::from(lines) || bottom <= pb.y {
            return;
        }
        // The zero-advance cluster marks the text edge, including the requested gap. The
        // letter hangs to its left in LTR paragraphs and to its right in RTL paragraphs.
        let Some(edge) = first.cl_left(0) else { return };
        let left = x + edge - if first.rtl { 0.0 } else { width };
        let area = Rect::new(left, pb.y, width, bottom - pb.y);
        // Web view has one continuous page, so page breaks never clear expired areas there.
        if pb.web {
            pb.excl.retain(|(rect, ..)| rect.bottom() > pb.y);
        }
        pb.excl.push((area, false, None, WrapText::BothSides, AreaKind::Object));
        pb.content_bottom = pb.content_bottom.max(bottom);
    }

    /// Start the next page or column if the lines just placed end one, or are not the last.
    fn after_lines(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder, forced: Option<LineEnd>, mark_with_break: bool) {
        let (block, body_top) = (self.block, self.body_top);
        // A paragraph that starts with a page break starts on the new page, its space before
        // there (Word).
        let starts_with_break = self.l0 == 1
            && self.pl.lines.first().is_some_and(|l| {
                self.p.text.get(l.start..l.stop).is_some_and(|t| !t.is_empty() && t.chars().all(|c| c == wordcraft_doc::para::PAGE_BREAK))
            });
        match forced {
            Some(LineEnd::PageBreak) if mark_with_break => {
                pb.new_page(block, body_top);
                pb.after_break_mark = true;
            }
            Some(LineEnd::PageBreak) if starts_with_break && !pb.web => {
                pb.new_page(block, body_top);
                self.space_here = self.pl.rp.space_before.max(0.0);
                pb.y += self.space_here;
            }
            Some(LineEnd::PageBreak) => pb.new_page(block, body_top),
            Some(LineEnd::ColumnBreak) => {
                pb.col_break_page = Some(pb.pages.len().saturating_sub(1));
                pb.advance(block, body_top);
                self.rewidth_after_column_break(ctx, pb);
            }
            _ if self.l0 < self.n() => pb.advance(block, body_top),
            _ => {}
        }
    }

    /// Unequal columns: the text after a column break is broken for its own column's width (Word),
    /// not the width of the column it started in.
    fn rewidth_after_column_break(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder) {
        if (pb.col_w() - self.width).abs() <= 0.5 {
            return;
        }
        let Some(resume) = self.pl.lines.get(self.l0).map(|l| l.start) else { return };
        let y0 = pb.y;
        // The floats were placed and drawn with the first piece: they stay there.
        let (p, block, excl_mark, eq_start, label) = (self.p, self.block, self.excl_mark, self.eq_start, &self.label);
        let (rects, relaid, relaid_rel, _) = with_page_map(ctx, &mut self.page_map, |ctx| {
            again(ctx, eq_start, |ctx| anchor_floats(ctx, pb, FloatAnchor { p, block, y0, before: 0.0, excl_mark, label, place: false }, &[]))
        });
        if let Some(k) = relaid.lines.iter().position(|l| l.start == resume) {
            (self.float_rects, self.pl, self.rel) = (rects, relaid, relaid_rel);
            (self.laid_page, self.laid_width) = (pb.number, pb.col_w());
            self.anchor_y = y0;
            self.space_applied = 0.0;
            self.l0 = k;
        }
    }

    /// Late floats anchored in the lines that fit in this column are placed here, so these lines
    /// are broken again around them ([`Flow::relay_wrap`]).
    fn place_due_late(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder) {
        if self.l0 == 0 || pb.web || self.late.placed.is_empty() {
            return;
        }
        self.late.piece = (pb.pages.len(), pb.col);
        let lines = self.l0..fitting(&self.pl, self.l0, pb.y, pb.bottom, (0, pb.top));
        self.place_due(ctx, pb, lines, pb.y - self.space_here);
    }

    /// Place the late floats due with this piece whose anchor line is in `lines`, positioned from
    /// `top`.
    fn place_due(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder, lines: std::ops::Range<usize>, top: f32) {
        for oi in self.late.due(self.p, &self.pl, lines) {
            place_late(ctx, pb, self.p, oi, top, &mut self.late);
        }
    }

    /// Late floats placed for lines past `l1` wait for the next piece. An overflow line keeps
    /// its floats because it is still emitted here. Whether the lines from `l0` are to be broken
    /// again without the released floats. Does nothing once the wrap relays are used up
    /// ([`MAX_WRAP_RELAYS`]).
    fn settle_late(&mut self, pb: &mut PageBuilder, l1: usize, overflow: bool) -> bool {
        let l0 = self.l0;
        if l0 == 0 || pb.web || self.late.placed.is_empty() || self.wrap_relays >= MAX_WRAP_RELAYS {
            return false;
        }
        let end = l1 + usize::from(overflow);
        let moved = self.late.release(self.p, &self.pl, end, &mut pb.excl) || self.late.keep_back(self.p, &self.pl, l0..end);
        moved && l1 > l0
    }

    /// The first piece's lines end at `l1` on this page. Floats anchored past them, on the next
    /// page, though [`anchor_floats`] thought they would fit here (footnotes, widow control…),
    /// are held back after all, once; and those held back whose anchor came back once they were
    /// out of the way are placed here as before, with the text wrapping around them rather than
    /// over it (before the notes of these lines are kept: the wrap can push their references on).
    /// Whether the paragraph was laid out again.
    fn recheck_late(&mut self, ctx: &mut Ctx, pb: &mut PageBuilder, l1: usize) -> bool {
        if self.l0 != 0 || pb.web {
            return false;
        }
        if l1 < self.n() && !self.rechecked && pb.col + 1 >= pb.cols.len() {
            self.rechecked = true;
            self.forced = late_floats(self.p, &self.pl, l1).into_iter().filter(|oi| !self.late.placed.contains_key(oi)).collect();
            if !self.forced.is_empty() {
                let mut force = self.forced.clone();
                force.extend(self.late.placed.keys());
                force.sort_unstable();
                let top = (pb.y, pb.y - self.anchor_y);
                self.reanchor(ctx, pb, top, &force);
                return true;
            }
        }
        let back = if self.forced.is_empty() { Vec::new() } else { self.late.due(self.p, &self.pl, 0..l1) };
        if !back.iter().any(|oi| self.forced.contains(oi)) {
            return false;
        }
        // The others are still held back.
        self.forced.retain(|oi| !back.contains(oi));
        let (keep, top) = (std::mem::take(&mut self.forced), (pb.y, pb.y - self.anchor_y));
        self.reanchor(ctx, pb, top, &keep);
        true
    }

    /// Leave the space after the paragraph, for the next one to merge with.
    fn finish(&self, pb: &mut PageBuilder, rooms: Rooms) {
        // A mark that stayed with its page break keeps its space after on that page too, and its
        // bottom border, drawn there: the next page starts with the next paragraph (Word,
        // compatibility modes 12 to 15).
        let rp = &self.pl.rp;
        let (bottom_room, space_after) = if pb.after_break_mark { (0.0, 0.0) } else { (rooms.bottom(), rp.space_after) };
        pb.y += bottom_room + space_after;
        pb.prev = Some((rp.style.clone(), rp.contextual_spacing, space_after, rp.after_auto, self.label.is_some()));
    }
}

/// The footnotes referenced on line `l` that aren't on the page yet, laid out.
fn notes_on_line(ctx: &mut Ctx, pb: &PageBuilder, l: &para::Line, notes: &[(usize, u32)], new_notes: &[NoteBox]) -> Vec<NoteBox> {
    let mut out = Vec::new();
    if pb.web {
        return out;
    }
    for (ci, id) in notes {
        if *ci >= l.c0
            && *ci < l.c1
            && !pb.notes.iter().chain(new_notes).any(|x| x.id == *id)
            && let Some(part) = ctx.doc.parts.get(id).filter(|p| p.kind == wordcraft_doc::PartKind::Footnote)
        {
            let blocks = part.blocks.clone();
            let BoxLayout { items, height: h, .. } = layout_box(ctx, BoxInput::other(StoryRef::Part(*id), &blocks, pb.sect.text_width(), 0, None));
            out.push(NoteBox { id: *id, items, h, cont: false });
        }
    }
    out
}

/// The bottom of the room for text on a page with the notes of the lines before (`new_notes`)
/// and those of this line (`line_notes`) at its foot.
fn notes_limit(pb: &PageBuilder, new_notes: &[NoteBox], line_notes: &[NoteBox]) -> f32 {
    let height = |notes: &[NoteBox]| notes.iter().map(|n| n.h).sum::<f32>();
    let extra = height(line_notes) + if pb.notes.is_empty() && new_notes.is_empty() && !line_notes.is_empty() { pb.seps.sep_h(false) } else { 0.0 };
    pb.bottom - height(new_notes) - if pb.notes.is_empty() && !new_notes.is_empty() { pb.seps.sep_h(false) } else { 0.0 } - extra
}

/// How far line `k` of `pl` may hang its leading below the body (`room`: as far as the page
/// lets it, see [`PageBuilder::hang_room`]; none with notes on the page or a footnote on the
/// line, which need the whole line): the line fits when its text does (Word). Only multiple
/// spacing above single leaves leading below the text ([`para::Line::leading`]); none under
/// shading or side borders, which run down the line's whole box, nor on a last line with a
/// bottom border, which has to be on the page (also when it closes its group at the page end).
fn line_hang(pl: &ParaLayout, k: usize, room: f32) -> f32 {
    let Some(l) = pl.lines.get(k) else { return 0.0 };
    let multiple = matches!(pl.rp.line_spacing, wordcraft_doc::props::LineSpacing::Multiple(m) if m > 1.0);
    let b = pl.rp.borders.unwrap_or_default();
    let shown = |e: Option<wordcraft_doc::props::Border>| e.is_some_and(|e| e.is_visible());
    if !multiple || pl.rp.shading.is_some() || shown(b.left) || shown(b.right) || (k + 1 >= pl.lines.len() && shown(b.bottom)) {
        return 0.0;
    }
    l.leading.min(room).max(0.0)
}

/// The room below a paragraph's last line should its border group end there with the page or
/// column ([`group_end`]): its own bottom border's, as a paragraph on its own takes. The line loop
/// and the keep look-aheads reserve it for every member. shortcut: a bottom border room larger
/// than the next member's first line needs (a large `w:space`) moves a last line on where the
/// group could go on; not measured in Word, check it there if documents show it.
fn end_room(pl: &ParaLayout) -> f32 {
    Edges::own(pl, 0, pl.lines.len()).sharing(pl).bottom
}

/// Notes too long for the rest of the page continue on the next one: the line still fits if the
/// notes before its last one, and that one's first line, fit below it. The notes then take the
/// rest of the page.
fn notes_split(pb: &PageBuilder, (new_notes, line_notes): (&[NoteBox], &[NoteBox]), bottom: f32) -> bool {
    line_notes.split_last().is_some_and(|(last, others)| {
        let before: f32 = pb.notes.iter().chain(new_notes).chain(others).map(|n| n.h).sum();
        let sep = pb.seps.sep_h(pb.notes.first().is_some_and(|n| n.cont));
        pb.body_floor().max(bottom) + sep + before + last.first_piece() + pb.seps.notice_h() <= pb.orig_bottom + 0.01
    })
}

/// Keep the notes of the lines that are placed (those referenced before `placed_end`) on the page.
fn add_notes(pb: &mut PageBuilder, mut new_notes: Vec<NoteBox>, notes: &[(usize, u32)], placed_end: usize) {
    new_notes.retain(|n| notes.iter().any(|(ci, nid)| *nid == n.id && *ci < placed_end));
    let before = pb.notes_h();
    pb.notes.extend(new_notes);
    if pb.balance.is_some() {
        // Balanced columns end where the balance puts them unless the notes reach higher.
        pb.cap_columns();
    } else {
        // Relative, so a bottom moved down for notes continuing on the next page stays put.
        pb.bottom -= pb.notes_h() - before;
    }
}

/// Line numbers for lines `l0..l1` of `pl` laid out from `y`, left of the column they are in:
/// each column of a multi-column section gets its own (#6018), as in Word. Line `skip` takes none.
fn line_numbers(ctx: &mut Ctx, pb: &mut PageBuilder, pl: &ParaLayout, (l0, l1): (usize, usize), y: f32, skip: Option<usize>) -> Vec<Placed> {
    let mut items = Vec::new();
    if let Some(ln) = pb.sect.line_numbers.clone().filter(|_| !pb.web && pl.rp.style != "Header" && !pl.rp.suppress_line_numbers)
        && let Some(first) = pl.lines.get(l0)
    {
        for li in l0..l1 {
            let Some(line) = pl.lines.get(li).filter(|l| !l.beside && skip != Some(li)) else { continue };
            // The first line of a paragraph going on from the line of the one before (#3986)
            // shares that line, numbered already, unless its first word went on the next one.
            if li == 0 && pl.shares_line() {
                continue;
            }
            pb.line_no = pb.line_no.saturating_add(1);
            let n = pb.line_no.saturating_add(ln.start.saturating_sub(1));
            if ln.count_by > 1 && !n.is_multiple_of(ln.count_by) {
                continue;
            }
            let num = ctx.number_para(n);
            let w = num.lines.first().and_then(|l| l.xs.last().copied()).unwrap_or(10.0);
            let dist = if ln.distance > 0.0 { ln.distance } else { 18.0 };
            let ly = y + (line.top - first.top) + (line.baseline - line.top) - num.lines.first().map(|l| l.baseline).unwrap_or(10.0);
            items.push(Placed::Lines {
                story: DECOR_STORY,
                path: Path(vec![]),
                para: num.clone(),
                l0: 0,
                l1: 1,
                x: pb.column_x() - dist - w,
                y: ly,
                turn: TextDirection::Horizontal,
            });
        }
    }
    items
}

/// Add a piece's items to the last page: those `behind` the text at the front, the rest at the end,
/// the `raised` ones among them (its floating objects) to be drawn over the page's text.
fn add_items(pb: &mut PageBuilder, behind: Vec<Placed>, items: Vec<Placed>, raised: std::ops::Range<usize>) {
    let n_behind = behind.len();
    if let Some(pg) = pb.pages.last_mut() {
        let at = pg.items.len().saturating_sub(pb.behind.last().copied().unwrap_or(0));
        if !raised.is_empty()
            && let Some(f) = pb.front.last_mut()
        {
            f.push(at.saturating_add(raised.start)..at.saturating_add(raised.end));
        }
        for (i, it) in behind.into_iter().enumerate() {
            pg.items.insert(i.min(pg.items.len()), it);
        }
        pg.items.extend(items);
    }
    if let Some(b) = pb.behind.last_mut() {
        *b += n_behind;
    }
}

fn place_para_in_flow(ctx: &mut Ctx, pb: &mut PageBuilder, p: &Paragraph, block: usize, body_top: f32) {
    let mut f = Flow::new(ctx, pb, p, (block, body_top));
    let spot = |pb: &PageBuilder| (pb.pages.len(), pb.col);
    let placed_at = spot(pb);
    // A continuous section's top mid-page is not a page top, so the break still applies. A
    // page-anchored frame is not content above the paragraph, so it does not make the break
    // apply either: the frame's wrap area moves the text below or beside it (#8577).
    let broke_before = f.pl.rp.page_break_before && !pb.at_page_top() && !pb.web;
    if broke_before {
        pb.new_page(block, body_top);
    }
    let section_top = pb.top;
    let before = f.gap_before(ctx, pb, broke_before);
    // The top of a continuous section rose by the space after taken off above it.
    let top_moved = (pb.top - section_top).abs() > 0.01;
    f.fresh_at = f.fresh(pb).then(|| spot(pb));
    pb.y += before;
    let mut rooms = Rooms::of(ctx, pb, block, &f.pl);
    let applied_before = f.keep_together(ctx, pb, &mut rooms, before);
    // A different top only matters when there is something to wrap around, or when the
    // section's top moved (the first paragraph of a continuous section rising by the space
    // after taken off above it): floats anchored to the paragraph follow it. Anywhere else, the
    // space after or before that contextual spacing or automatic spacing dropped leaves the
    // paragraph's floats where they are.
    if spot(pb) != placed_at || ((pb.y - f.guess).abs() > 0.01 && (!pb.excl.is_empty() || top_moved)) {
        let y0 = pb.y;
        f.reanchor(ctx, pb, (y0, applied_before), &[]);
        f.anchor_y = y0 - applied_before;
    }
    while f.l0 < f.n() {
        // A paragraph moved on from the shared line (`unjoin`) is laid out again with borders of its own.
        rooms = rooms.relaid(&f.pl);
        f.keep_again(ctx, pb, &mut rooms);
        rooms = rooms.relaid(&f.pl);
        f.place_due_late(ctx, pb);
        f.relay_wrap(ctx, pb);
        f.relay_pages(ctx, pb);
        // What is laid out for these lines from here (their footnotes) is on this page.
        ctx.fields.page = pb.number;
        // A paragraph's first line may start below its top (pushed down by a floating object).
        let Some(first) = f.pl.lines.get(f.l0) else { break };
        let lead = if f.l0 == 0 { first.top.max(0.0) + rooms.head.top } else { 0.0 };
        let notes = para_notes(ctx.doc, p, &f.pl);
        // A line shared with its group's box can end that box, lower down: the closing rule needs its room below.
        let rule = if f.shares_group_line(f.l0, rooms) { pb.rule_room() } else { 0.0 };
        let mut fit = f.fit_lines(ctx, pb, &notes, (lead, end_room(&f.pl).max(rule)));
        let (end, widowed) = f.settled_end(ctx, pb, &fit);
        let settled = end;
        fit.l1 = end;
        fit.l1 = f.kept_tail_end(ctx, pb, rooms, &fit);
        let kept_over = fit.l1 < settled;
        // On a fresh column an unfitting line can overflow. Strict widow control instead moves
        // the lines on without emitting anything and must release their late floats as well.
        let overflow = fit.l1 == f.l0 && f.fresh_start(pb) && !widowed && !kept_over;
        if f.settle_late(pb, fit.l1, overflow) {
            continue;
        }
        if fit.l1 == f.l0 {
            // Balancing: widow/orphan control moved all the lines that fit on to the next column
            // (or, short of room, the page after, which fails the try), where the lines of a
            // column's first paragraph would otherwise overflow it. Lines pushed back for a row
            // beside a floating object keep the overflow as before.
            if !overflow {
                f.move_on(ctx, pb, &mut rooms);
                continue;
            }
            fit.l1 = f.l0 + 1; // can't fit even one line on an empty page: overflow
        }
        if f.recheck_late(ctx, pb, fit.l1) {
            continue;
        }
        let (forced, mark_with_break) = (fit.forced, fit.mark_with_break);
        f.emit(ctx, pb, rooms, (lead, fit, &notes));
        f.after_lines(ctx, pb, forced, mark_with_break);
    }
    f.finish(pb, rooms);
}

/// Whether `range` of `p`'s text holds nothing but zero-width markers (bookmarks, field and
/// control boundaries…), or nothing at all: a line of them takes no room after a page break.
pub(crate) fn only_markers(p: &Paragraph, range: std::ops::Range<usize>) -> bool {
    let Some(text) = p.text.get(range.clone()) else { return false };
    text.char_indices().all(|(i, c)| c == wordcraft_doc::para::OBJ && p.object_at(range.start + i).is_some_and(InlineObject::is_marker))
}

/// The outline of the body for an Outline view pass.
pub(crate) struct OutlinePass {
    view: outline::OutlineView,
    levels: Vec<u8>,
    pub(crate) hidden: Vec<bool>,
}

impl OutlinePass {
    pub(crate) fn new(doc: &Document, view: outline::OutlineView) -> Self {
        let levels = outline::levels(doc);
        let hidden = outline::hidden(&levels, &view);
        OutlinePass { view, levels, hidden }
    }
}

/// A body paragraph in Outline view (one long sheet: no page or column breaks, no floats
/// wrapping): indented by its level behind its symbol; hidden when collapsed or deeper than Show
/// Level; body text cut to its first line with Show First Line Only.
pub(crate) fn place_outline_para(ctx: &mut Ctx, pb: &mut PageBuilder, p: &Paragraph, block: usize, o: &OutlinePass) {
    // List numbers count the hidden paragraphs too.
    let label = ctx.next_label(p);
    if o.hidden.get(block).copied().unwrap_or(false) {
        return;
    }
    let level = o.levels.get(block).copied().unwrap_or(outline::BODY);
    let indent = outline::indent(&o.levels, block);
    let x = pb.col_x() + indent + outline::SYMBOL_W;
    let width = (pb.col_w() - indent - outline::SYMBOL_W).max(72.0);
    let q = outline::outline_para(ctx.doc, p, o.view.plain);
    ctx.fields.page = pb.number;
    let pl = ctx.para_labelled(&q, width, None, &[], 0.0, label);
    pb.y += pl.rp.space_before.max(0.0);
    let n = pl.lines.len();
    let l1 = if o.view.first_line_only && level >= outline::BODY { n.min(1) } else { n };
    // Its borders take their room above and below its lines.
    let edges = Edges::own(&pl, 0, l1);
    let y = pb.y + pl.lines.first().map(|f| f.top.max(0.0)).unwrap_or(0.0) + edges.top;
    let bottom_room = edges.bottom;
    let mut items = Vec::new();
    push_para(&mut items, (StoryRef::Body, &[block as u32]), &pl, (0, l1), (x, y), width, edges);
    let at = ObjFrame {
        page: Some(PageFrame { sect: pb.sect, margin_area: None, origin: (0.0, 0.0), number: pb.number, mirror: ctx.mirror }),
        col: (x, width),
        para_y: y,
        table_chr: None,
        pinned: None,
        late: None,
    };
    let (behind, front) = place_objects(
        ctx,
        &ObjectPlacement {
            story: StoryRef::Body,
            path: &[block as u32],
            p: &q,
            pl: &pl,
            lines: (0, l1),
            origin: (x, y),
            at: &at,
            floats: &HashMap::new(),
            depth: 0,
        },
    );
    items.extend(front);
    let children = level < outline::BODY && outline::has_children(&o.levels, block);
    // Collapsed, or with something under it hidden by Show Level: the wavy line says so.
    let collapsed = children && o.hidden.get(block + 1).copied().unwrap_or(false);
    items.extend(outline::symbol_items(&pl, x, y, level, children, collapsed));
    if let Some(pg) = pb.page() {
        for (i, it) in behind.into_iter().enumerate() {
            pg.items.insert(i.min(pg.items.len()), it);
        }
        pg.items.extend(items);
    }
    if let (Some(f), Some(l)) = (pl.lines.first(), l1.checked_sub(1).and_then(|k| pl.lines.get(k))) {
        pb.y = y + (l.top + l.height - f.top);
    }
    pb.y += bottom_room + pl.rp.space_after.max(0.0);
}

/// How far a paragraph with mirrored indents (`w:mirrorIndents`) moves right on page `number`:
/// its left and right indents are the inside and outside ones, which swap sides on even pages.
fn mirror_shift(rp: &wordcraft_doc::resolve::ResolvedPara, number: u32, web: bool) -> f32 {
    if !rp.mirror_indents || web || !number.is_multiple_of(2) {
        return 0.0;
    }
    let (left, right) = rp.visual_indents();
    right - left
}

/// Whether a paragraph (resolved as `rp`, `labelled` when it gets a list label) takes away the
/// space after of the paragraph above it (`above`, as in `PageBuilder::prev`): same-style
/// contextual spacing the one above asks for, or automatic spacing between two list items. The
/// tests `Flow::merge_gap` makes.
fn drops_space_after(above: &(String, bool, f32, bool, bool), rp: &wordcraft_doc::resolve::ResolvedPara, labelled: bool) -> bool {
    let (style, ctxl, _, after_auto, listed) = above;
    (*style == rp.style && *ctxl) || (*listed && labelled && *after_auto)
}

/// The space after body paragraph `block` (resolved as `rp`) that is really left below it: none
/// when contextual spacing or automatic spacing between list items drops it before the next
/// paragraph. Same tests as the spacing between paragraphs in `place_para_in_flow`: contextual
/// spacing removes this paragraph's space after only when this one asks for it, and the next
/// counts as a list item when it gets a label.
fn space_after_kept(ctx: &Ctx, block: usize, rp: &wordcraft_doc::resolve::ResolvedPara, listed: bool) -> f32 {
    let after = rp.space_after.max(0.0);
    if after <= 0.0 {
        return 0.0;
    }
    if let Some(Block::Para(next)) = ctx.doc.body.get(block + 1).map(|b| &**b) {
        let nrp = ctx.doc.styles.resolve_para(&next.props);
        if nrp.style == rp.style && rp.contextual_spacing {
            return 0.0;
        }
        if listed && rp.after_auto && ctx.has_label(next) {
            return 0.0;
        }
    }
    after
}

/// Whether a line of `pl` ends in a page or column break: the paragraph after it starts on a
/// later page or column wherever this one goes, so keep with next can't hold them together.
fn holds_break(pl: &ParaLayout) -> bool {
    pl.lines.iter().any(|l| matches!(l.end, LineEnd::PageBreak | LineEnd::ColumnBreak))
}

/// Whether nothing after `block` can be kept with it on its page: it is the document's last
/// block, or the paragraph after it has a page break before. (A frame placed at its page position
/// starts no page, whatever it says.)
fn nothing_kept_after(ctx: &Ctx, block: usize) -> bool {
    match ctx.doc.body.get(block + 1).map(|b| &**b) {
        None => true,
        Some(Block::Para(p)) => !in_page_frame(ctx, p) && ctx.doc.styles.resolve_para(&p.props).page_break_before,
        Some(_) => false,
    }
}

/// Whether `pl` ends with a page break and then only its mark, which stays with the break and
/// draws no bottom border there.
fn ends_in_break_mark(p: &Paragraph, pl: &ParaLayout) -> bool {
    pl.lines.len() >= 2
        && pl
            .lines
            .get(pl.lines.len() - 2)
            .is_some_and(|line| line.end == LineEnd::PageBreak && pl.lines.last().is_some_and(|mark| only_markers(p, mark.start..mark.stop)))
}

/// A paragraph's spacing state carried into the gap before the next paragraph (same fields as
/// `PageBuilder::prev`).
struct PrevGap {
    style: String,
    contextual: bool,
    after: f32,
    after_auto: bool,
    listed: bool,
}

impl PrevGap {
    /// The spacing state below a paragraph resolved to `rp`, with a list label or not.
    fn of(rp: &wordcraft_doc::resolve::ResolvedPara, listed: bool) -> Self {
        PrevGap { style: rp.style.clone(), contextual: rp.contextual_spacing, after: rp.space_after, after_auto: rp.after_auto, listed }
    }
}

/// Settle the vertical spacing between `prev` and a following paragraph (`rp`, `listed`): returns
/// `(after_kept, before_kept)` — how much of `prev.after` stays below the previous paragraph and
/// how much of `before` is added before the next one.
fn settle_gap(prev: &PrevGap, mut before: f32, rp: &wordcraft_doc::resolve::ResolvedPara, listed: bool, sum_spacing: bool) -> (f32, f32) {
    let mut after = prev.after;
    // Contextual spacing suppresses each paragraph's own side of the gap.
    if prev.style == rp.style {
        if prev.contextual {
            before = (before - after).max(0.0);
            after = 0.0;
        }
        if rp.contextual_spacing {
            before = 0.0;
        }
    }
    // Automatic spacing: none between two list items (as in an HTML list; measured in Word:
    // any two items, of one list or two, at any level).
    if prev.listed && listed {
        if prev.after_auto {
            after = 0.0;
        }
        if rp.before_auto {
            before = 0.0;
        }
    }
    // The space between two paragraphs is the larger of the first's space after and the
    // second's space before, not their sum.
    if before > 0.0 && after > 0.0 && !sum_spacing {
        before = (before - after).max(0.0);
    }
    (after, before)
}

/// The room the paragraphs after `block` need on the page for keep with next: enough of the
/// next one to start there — its first line, two of its lines with widow/orphan control (it
/// doesn't leave a single line at the bottom of a page; it moves over whole instead), all three
/// of a three-line one under that control (two would leave a widow), or all
/// of it under keep lines together — or all of it and what it keeps with in turn when it is
/// kept with the next too (a chain moves together in Word), to the end of the chain or `room`,
/// whichever comes first: a chain taller than a page is not carried over (#6593). Word carries a
/// kept heading over when the paragraph after it cannot start on the page (#966). `prev` is the
/// spacing below `block`, settled with the next paragraph's space before as placing does.
/// The chain stops at a paragraph that starts a new page anyway: nothing after it needs room
/// here (#6593). `new_page`: the next section starts on a new page, so the chain ends at the
/// paragraph closing this one. `hang_room`: how far a line's leading may hang below the body on
/// this page (see [`PageBuilder::hang_room`]; none with footnotes).
fn next_first_line(
    ctx: &mut Ctx,
    block: usize,
    width: f32,
    prev: PrevGap,
    new_page: bool,
    counters: &mut Counters,
    (room, hang_room): (f32, f32),
) -> f32 {
    // Where the paragraph at `block` ends a section, the lists that start over after a section
    // break do before the next one counts, as when it is placed (#7382).
    if let Some(Block::Para(p)) = ctx.doc.body.get(block).map(|b| &**b)
        && p.section.is_some()
    {
        counters.section_break(&ctx.doc.numbering);
    }
    if nothing_kept_after(ctx, block) {
        return 0.0;
    }
    chain_room(ctx, block + 1, width, Some(prev), new_page, counters, (room, hang_room)).unwrap_or(room)
}

/// Most paragraphs of a keep-with-next chain measured to tell whether it fits on a page; a longer
/// chain is taken not to fit.
const MAX_CHAIN: usize = 512;

/// The room the paragraphs from `first` on need on the page: each kept with the next in full,
/// then enough of the paragraph ending the chain to start there (see [`next_first_line`]). Uses
/// placement-equivalent spacing: `prev` settles the gap into `first`, or `None` measures `first`
/// at the top of a fresh page (dropping positive `space_before`, matching [`Flow::keep_together`]).
/// A paragraph in a frame placed at its page position is out of the flow and takes no room. The
/// chain ends early at a paragraph that starts a new page, after one that ends in a page break,
/// and (with `new_page`) at the paragraph closing the section. Stops adding once past `limit`.
/// `None` when [`MAX_CHAIN`] kept paragraphs were not enough to reach the chain's end.
/// `hang_room`: see [`next_first_line`].
fn chain_room(
    ctx: &mut Ctx,
    first: usize,
    width: f32,
    mut prev: Option<PrevGap>,
    new_page: bool,
    counters: &mut Counters,
    (limit, mut hang_room): (f32, f32),
) -> Option<f32> {
    let mut total = 0.0;
    // What the chain needs at least: each kept paragraph's last line takes its group's bottom
    // border room along, as in the line loop.
    let mut least = 0.0f32;
    let mut block = first;
    let room = 'chain: {
        for n in 0..=MAX_CHAIN {
            match ctx.doc.body.get(block).map(|b| &**b) {
                Some(Block::Para(p)) if in_page_frame(ctx, p) => {
                    // Placed at its page position, as `place_page_text_frame` does, and it takes its
                    // list number there: the paragraphs either side of it settle their spacing as if
                    // it weren't there (#6593 review).
                    let numbering = p.props.numbering.or(ctx.doc.styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0);
                    if let Some(n) = numbering {
                        counters.next_label_indexed(&ctx.numbering, n.num, n.level);
                    }
                    block += 1;
                }
                Some(Block::Para(p)) => {
                    // Keep list indents and label metrics without consuming the document counters.
                    let rp = ctx.doc.styles.resolve_para(&p.props);
                    if block > first && rp.page_break_before {
                        break 'chain Some(total);
                    }
                    let label = p
                        .props
                        .numbering
                        .or(rp.numbering)
                        .filter(|n| n.num != 0)
                        .and_then(|n| counters.next_label_indexed(&ctx.numbering, n.num, n.level));
                    let listed = label.is_some();
                    let pl = para_ahead_or_lay(ctx, p, width, label);
                    let gap = match &prev {
                        Some(prev) => {
                            let (after, before) = settle_gap(prev, pl.rp.space_before, &pl.rp, listed, ctx.doc.settings.sum_paragraph_spacing);
                            after + before
                        }
                        None => pl.rp.space_before.min(0.0),
                    };
                    // Its border room in its border group: the between border's above a later member
                    // (a group ends with its page: measured from a fresh page's top, it has its own top
                    // border), none below a member the group goes on from.
                    let body = &ctx.doc.body;
                    let group = |j: Option<usize>| joined(ctx, body, block, j, None, &|_| true);
                    let Edges { top, bottom, .. } = Edges::grouped(&pl, prev.is_some() && group(block.checked_sub(1)), group(Some(block + 1)));
                    let notes = para_notes(ctx.doc, p, &pl);
                    // The paragraph closing the section, when the next section starts a new page, keeps
                    // with nothing on this page (Word ignores its Keep with next).
                    let keeps = pl.rp.keep_next && !(new_page && p.section.is_some());
                    // One ending in a page break and its mark: nothing after it is on this page, and
                    // it has no bottom border or space after here (`Flow::keep_together`).
                    if keeps && !web_view(ctx) && ends_in_break_mark(p, &pl) {
                        break 'chain Some(total + gap + top + pl.height);
                    }
                    // One holding a page or column break isn't kept with the next (#6919), nor is the
                    // document's last paragraph, nor one before a paragraph starting a new page: what
                    // follows is not on this page.
                    let kept = keeps && (web_view(ctx) || !holds_break(&pl)) && !nothing_kept_after(ctx, block);
                    if kept && n < MAX_CHAIN {
                        least = least.max(total + gap + top + pl.height + end_room(&pl));
                        total += gap + top + pl.height + bottom;
                        if total > limit {
                            break 'chain Some(total);
                        }
                        // Its footnotes go on the page with it: nothing after them hangs there.
                        if footnote_before(ctx.doc, &notes, usize::MAX) {
                            hang_room = 0.0;
                        }
                        prev = Some(PrevGap::of(&pl.rp, listed));
                        if p.section.is_some() {
                            counters.section_break(&ctx.doc.numbering);
                        }
                        block += 1;
                        continue;
                    }
                    if kept {
                        break 'chain None;
                    }
                    // The empty paragraph closing a section before a new page stays at the bottom of a
                    // full page anyway: it needs no room, unless it keeps its lines together, which
                    // moves it (#3934).
                    if new_page && p.section.is_some() && !pl.rp.keep_lines && p.text.is_empty() {
                        break 'chain Some(total);
                    }
                    // The room this one needs to start on the page with the kept paragraph before
                    // it (#966). The last line it needs there has to fit with its text only (the
                    // leading below may hang into the bottom margin as the line loop lets it, see
                    // `line_hang`), and with its group's bottom border room when that line ends the
                    // paragraph (`end_room`), but not below a mark kept with its page break (`keep_together`).
                    let (doc, end) = (ctx.doc, if ends_in_break_mark(p, &pl) { 0.0 } else { end_room(&pl) });
                    let fit = |h: f32, k: usize| match pl.lines.get(k) {
                        Some(_) if k + 1 >= pl.lines.len() && end > 0.0 => h + end,
                        Some(l) => h - line_hang(&pl, k, if footnote_before(doc, &notes, l.c1) { 0.0 } else { hang_room }),
                        None => h,
                    };
                    let to = |k: usize| match (pl.lines.first(), pl.lines.get(k)) {
                        (Some(first), Some(last)) => fit(last.top + last.height - first.top, k),
                        _ => 0.0,
                    };
                    break 'chain Some(
                        total
                            + gap
                            + top
                            + if pl.rp.keep_lines {
                                // All of it, with its bottom border room, as `Flow::keep_together`
                                // takes it.
                                fit(pl.height, pl.lines.len().saturating_sub(1))
                            } else if pl.rp.widow_control && pl.lines.len() >= 2 {
                                // Neither split of three lines is allowed (`settled_end`).
                                to(if pl.lines.len() == 3 { 2 } else { 1 })
                            } else {
                                to(0)
                            },
                    );
                }
                Some(Block::Table(t)) => {
                    // A table starts below the space after the paragraph before it.
                    let after = prev.map_or(0.0, |p| p.after);
                    let need = if t.props.float.is_none() {
                        // Each paragraph of a long chain reaches the same table: measured once while
                        // its inputs stay the same (#6593 review).
                        let state = (ctx.eq_count, ctx.fields.page_key());
                        match &ctx.chain_table {
                            Some((at, w, c, st, need)) if (*at, *w, st) == (block, width.to_bits(), &state) && c == &*counters => *need,
                            _ => {
                                // Measured with the look-ahead's counters (a list that started over
                                // at a section break), the live ones put back after.
                                let live = std::mem::replace(&mut ctx.counters, counters.clone());
                                let need = table_start_need(ctx, t, block, width);
                                ctx.counters = live;
                                ctx.chain_table = Some((block, width.to_bits(), counters.clone(), (ctx.eq_count, ctx.fields.page_key()), need));
                                need
                            }
                        }
                    } else {
                        24.0
                    };
                    break 'chain Some(total + after + need);
                }
                None => break 'chain Some(total),
            }
        }
        Some(total)
    };
    room.map(|room| room.max(least))
}

/// Whether the whole keep-with-next chain `block` is in, from the paragraph that starts it, needs
/// more than `room` (a line's leading hanging below it as far as `hang_room` lets it): then it cannot be kept on one page, and Word lays it out from where it is
/// and breaks it at the page bottom rather than carrying its tail over (#6593). The chain is
/// measured with the list counters as they stood at its start ([`Ctx::chain_start`]), so its
/// labels are the ones it was placed with.
fn chain_overflows(ctx: &mut Ctx, block: usize, width: f32, new_page: bool, (room, hang_room): (f32, f32)) -> bool {
    let mut start = block;
    for _ in 0..MAX_CHAIN {
        if chain_starts_at(ctx, start) {
            let mut counters = match &ctx.chain_start {
                Some((at, counters)) if *at == start => counters.clone(),
                _ => ctx.counters.clone(),
            };
            return chain_room(ctx, start, width, None, new_page, &mut counters, (room + 0.01, hang_room)).is_none_or(|h| h > room + 0.01);
        }
        start -= 1;
    }
    true
}

/// Whether a keep-with-next chain that body block `block` is in starts there: it starts a new
/// page, or the paragraph before it is not kept with the next or holds a page or column break
/// (where [`chain_room`] ends the chain before it). A paragraph in a frame placed at its page position
/// is not in the chain ([`chain_room`] passes over it), and its page break before starts no page:
/// the one before that frame counts.
fn chain_starts_at(ctx: &Ctx, block: usize) -> bool {
    let body = &ctx.doc.body;
    // A frame placed at its page position starts no page, whatever its page break before says.
    let starts_page =
        body.get(block).and_then(|b| b.as_para()).is_some_and(|p| !in_page_frame(ctx, p) && ctx.doc.styles.resolve_para(&p.props).page_break_before);
    let kept_before = body[..block.min(body.len())]
        .iter()
        .rev()
        .find(|b| b.as_para().is_none_or(|p| !in_page_frame(ctx, p)))
        .and_then(|b| b.as_para())
        .is_some_and(|p| ctx.doc.styles.resolve_para(&p.props).keep_next && !holds_page_break(ctx, p));
    starts_page || !kept_before
}

/// Whether `p`'s text holds a page or column break the layout shows (not hidden or a hidden
/// deletion, and not in the web views): then it isn't kept with the next, and the chain ends there
/// ([`holds_break`] finds the same in its layout).
fn holds_page_break(ctx: &Ctx, p: &Paragraph) -> bool {
    !web_view(ctx)
        && p.text.char_indices().any(|(i, c)| {
            matches!(c, wordcraft_doc::para::PAGE_BREAK | wordcraft_doc::para::COLUMN_BREAK) && {
                let rc = ctx.doc.styles.resolve_char_in(p.props.style.as_deref(), None, p.props_of_char(i));
                !para::left_out(ctx.doc, &rc, ctx.opts.show_hidden, ctx.opts.hides_deleted(StoryRef::Body))
            }
        })
}

/// Whether body paragraph `p`, at `block`, starts a keep-with-next chain.
fn starts_chain(ctx: &Ctx, p: &Paragraph, block: usize) -> bool {
    ctx.doc.styles.resolve_para(&p.props).keep_next
        && ctx.doc.body.get(block).is_some_and(|b| b.as_para().is_some_and(|q| std::ptr::eq(q, p)))
        && chain_starts_at(ctx, block)
}

/// `p` laid out at `width` ahead of placing it, from the cache when it can be.
fn para_ahead_or_lay(ctx: &mut Ctx, p: &Paragraph, width: f32, label: Option<(String, Level)>) -> Arc<para::ParaLayout> {
    match ctx.para_ahead(p, width, label.clone()) {
        Some(pl) => pl,
        None => {
            let env = para::ParaEnv {
                doc: ctx.doc,
                width,
                label,
                fields: &ctx.fields,
                show_hidden: ctx.opts.show_hidden,
                field_codes: ctx.opts.field_codes,
                hide_deleted: ctx.opts.hides_deleted(StoryRef::Body),
                table: None,
                proofing: None,
                typing_word: None,
                numeral: ctx.opts.numeral,
                exclusions: &[],
                space_before: 0.0,
                eq_number: ctx.eq_count,
                read_line_spacing: if ctx.opts.view == ViewMode::Read { ctx.opts.read_line_spacing } else { None },
                grid: ctx.grid,
                fit_objects: false,
                fitted: &[],
                joined: false,
            };
            Arc::new(para::layout_para(p, &env))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::Pos;
    use wordcraft_doc::para::{Anchor, Float, LINE_BREAK, Wrap, WrapText};
    use wordcraft_doc::props::LineSpacing;
    use wordcraft_geom::Rect;

    /// The spacing below body paragraph `block`, as `Flow::keep_together` passes it on.
    fn prev_of(ctx: &Ctx, block: usize) -> PrevGap {
        let p = ctx.doc.body[block].as_para().unwrap();
        PrevGap::of(&ctx.resolve_spaced(&p.props), ctx.has_label(p))
    }

    /// A kept paragraph's space after in lines, dropped by its contextual spacing, comes off the
    /// next one's space before at the section's line pitch, as it is placed: one 18 pt grid line.
    #[test]
    fn a_dropped_space_after_in_lines_comes_off_at_the_grid_pitch() {
        crate::test_fonts();
        let room = |lines: f32| {
            let mut doc = Document::from_text("Kept\nNext");
            doc.last_section.doc_grid =
                Some(wordcraft_doc::section::DocGrid { kind: wordcraft_doc::section::DocGridType::Lines, line_pitch: 18.0, char_space: 0 });
            let kept = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            (kept.props.contextual_spacing, kept.props.space_after, kept.props.space_after_lines) = (Some(true), Some(0.0), Some(lines));
            doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.space_before = Some(40.0);
            let mut room = 0.0;
            crate::pass::with_flow_page(&doc, |ctx, pb| {
                ctx.grid = crate::para::Grid::of(ctx.doc, &doc.last_section);
                room = next_first_line(ctx, 0, pb.col_w(), prev_of(ctx, 0), false, &mut ctx.counters.clone(), (f32::INFINITY, 0.0));
            });
            room
        };
        let dropped = room(0.0) - room(1.0);
        assert!((dropped - 18.0).abs() < 0.01, "{dropped} comes off, not 18");
    }

    /// The room kept for the gap below a paragraph counts the next one's space before in lines
    /// at the section's line pitch, as it is placed.
    #[test]
    fn the_gap_after_counts_the_next_space_before_in_lines_at_the_grid_pitch() {
        crate::test_fonts();
        // 10 pt after and one 18 pt grid line before: the gap is the larger, 18 pt. A reference
        // with 18 pt after and nothing before has the same gap.
        let room = |lines: bool| {
            let mut doc = Document::from_text("Kept\nNext");
            doc.last_section.doc_grid =
                Some(wordcraft_doc::section::DocGrid { kind: wordcraft_doc::section::DocGridType::Lines, line_pitch: 18.0, char_space: 0 });
            doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.space_after = Some(if lines { 10.0 } else { 18.0 });
            let next = doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            next.props.space_before = Some(if lines { 5.0 } else { 0.0 });
            next.props.space_before_lines = lines.then_some(1.0);
            let mut reserved = None;
            crate::pass::with_flow_page(&doc, |ctx, pb| {
                ctx.grid = crate::para::Grid::of(ctx.doc, &doc.last_section);
                reserved = Some(next_first_line(ctx, 0, pb.col_w(), prev_of(ctx, 0), false, &mut ctx.counters.clone(), (f32::INFINITY, 0.0)));
            });
            reserved.expect("the flow page was measured")
        };
        let (lines, points) = (room(true), room(false));
        assert!((lines - points).abs() < 0.01, "the room with the space before in lines is {lines}, not {points}");
    }

    #[test]
    fn kept_paragraphs_reserve_no_room_for_suppressed_spacing() {
        crate::test_fonts();
        let room = |doc: &Document| {
            let mut reserved = None;
            crate::pass::with_flow_page(doc, |ctx, pb| {
                reserved = Some(next_first_line(ctx, 0, pb.col_w(), prev_of(ctx, 0), false, &mut ctx.counters.clone(), (f32::INFINITY, 0.0)));
            });
            reserved.expect("the flow page was measured")
        };
        for automatic_list in [false, true] {
            let mut base = Document::from_text("Kept paragraph\nFollowing paragraph");
            if automatic_list {
                let num = Arc::make_mut(&mut base.numbering).add_list(wordcraft_doc::ListKind::Numbered);
                for block in 0..2 {
                    base.para_mut(StoryRef::Body, &Path::top(block)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
                }
            }
            let q = base.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            q.props.space_before = Some(0.0);
            let mut spaced = base.clone();
            let q = spaced.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            q.props.space_before = Some(48.0);
            if automatic_list {
                q.props.space_before_auto = Some(true);
            } else {
                q.props.contextual_spacing = Some(true);
            }
            assert_eq!(room(&spaced), room(&base), "suppressed spacing takes no room (list: {automatic_list})");
        }
    }

    /// #7382: the look-ahead from a paragraph that ends a section starts the lists flagged to
    /// restart after a section break over before it counts the next paragraph, as placing does,
    /// and a table after it is measured with those counters, the live ones left as they were.
    #[test]
    fn the_look_ahead_starts_flagged_lists_over_after_a_section_end() {
        crate::test_fonts();
        let mut doc = Document::from_text("One\nTwo");
        let numbering = Arc::make_mut(&mut doc.numbering);
        let num = numbering.add_list(wordcraft_doc::ListKind::Numbered);
        let abs = numbering.num(num).unwrap().abstract_id;
        numbering.abstracts.iter_mut().find(|a| a.id == abs).unwrap().restart_after_section_break = true;
        for block in 0..2 {
            doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        }
        doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::default());
        let mut t = wordcraft_doc::Table::new(1, 1, 200.0);
        t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(Paragraph::with_text("cell", Default::default()))];
        doc.body.push(wordcraft_doc::Block::Table(t).into());
        crate::pass::with_flow_page(&doc, |ctx, pb| {
            // "One" counted: the live counters stand at 1.
            ctx.next_label(doc.body[0].as_para().unwrap());
            let live = ctx.counters.values(&ctx.doc.numbering, num);
            let mut ahead = ctx.counters.clone();
            next_first_line(ctx, 0, pb.col_w(), prev_of(ctx, 0), false, &mut ahead, (f32::INFINITY, 0.0));
            // "Two" counted again from 1 in the look-ahead.
            assert_eq!(ahead.values(&ctx.doc.numbering, num).unwrap()[0], 1);
            assert_eq!(ctx.counters.values(&ctx.doc.numbering, num), live, "the live counters are untouched");
            // From "Two", the table is measured with the look-ahead's counters and gives them back.
            let mut ahead = ctx.counters.clone();
            next_first_line(ctx, 1, pb.col_w(), prev_of(ctx, 1), false, &mut ahead, (f32::INFINITY, 0.0));
            assert_eq!(ctx.counters.values(&ctx.doc.numbering, num), live, "the live counters are put back");
        });
    }

    #[test]
    fn strict_balancing_remeasures_kept_lines_in_the_next_column() {
        crate::test_fonts();
        let mut doc = Document::new();
        doc.settings.compat_mode = Some(15);
        doc.last_section.columns.count = 2;
        let mut p = Paragraph::with_text("One two three four five six", Default::default());
        p.props.line_spacing = Some(LineSpacing::Exactly(14.0));
        p.props.keep_lines = Some(true);
        doc.body = vec![wordcraft_doc::para_block(p)];
        let p = doc.body[0].as_para().unwrap();

        crate::pass::with_flow_page(&doc, |ctx, pb| {
            let top = pb.top;
            pb.balance = Some((0, 28.1));
            pb.cap_columns();
            // A preceding floating object leaves a narrow strip of the first column, but does
            // not occupy the second column. The same kept paragraph fits there in one line.
            pb.excl.push((Rect::new(pb.col_x(), top, pb.col_w() - 26.0, 100.0), false, None, WrapText::BothSides, crate::floats::AreaKind::Object));
            place_para_in_flow(ctx, pb, p, 0, top);

            assert_eq!(pb.pages.len(), 1, "a fitting candidate kept the balance attempt on its page");
            assert_eq!(pb.col, 1);
            assert!(
                pb.pages[0]
                    .items
                    .iter()
                    .any(|item| { matches!(item, Placed::Lines { x, l0: 0, l1: 1, story: StoryRef::Body, .. } if (*x - pb.col_x()).abs() < 0.01) })
            );
        });
    }

    #[test]
    fn strict_widow_control_releases_a_late_float_when_no_line_is_emitted() {
        crate::test_fonts();
        let mut doc = Document::new();
        doc.settings.compat_mode = Some(15);
        doc.last_section.columns.count = 2;
        let mut p = Paragraph::with_text(&format!("First{LINE_BREAK}Second{LINE_BREAK}Third"), Default::default());
        p.props.line_spacing = Some(LineSpacing::Exactly(14.0));
        p.props.widow_control = Some(true);
        doc.body = vec![wordcraft_doc::para_block(p)];
        let anchor = Pos::body(0, "First".len() + LINE_BREAK.len_utf8());
        let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
        doc.insert_object(&anchor, crate::tests::rect_shape(20.0, 20.0, float), &Default::default()).unwrap();
        let p = doc.body[0].as_para().unwrap();

        crate::pass::with_flow_page(&doc, |ctx, pb| {
            let top = pb.top;
            let height = 14.1;
            pb.advance(0, top); // start in the last column of the previous page
            pb.bottom = top + height;
            pb.balance = Some((1, height));
            let mut flow = Flow::new(ctx, pb, p, (0, top));
            assert!(pb.excl.is_empty(), "the float waits for its anchor line");

            // Continue after the first line. The balance attempt can fit only one of the two lines left.
            flow.l0 = 1;
            pb.advance(0, top);
            assert!(flow.fresh(pb));
            assert!((pb.bottom - pb.top - height).abs() < 0.01);
            flow.place_due_late(ctx, pb);
            assert_eq!(pb.excl.len(), 1, "the anchor line fits before widow control");

            let fit = flow.fit_lines(ctx, pb, &[], (0.0, 0.0));
            assert_eq!(fit.l1, 2);
            let (end, widowed) = flow.settled_end(ctx, pb, &fit);
            assert_eq!((end, widowed), (1, true));
            let overflow = end == flow.l0 && flow.fresh(pb) && !widowed;
            assert!(!flow.settle_late(pb, end, overflow));
            assert!(pb.excl.is_empty(), "no text is emitted here, so no wrap area may remain here");
        });
    }
}
