use super::boxes::{BoxInput, Joint, box_rules, layout_box, stretch_end};
use super::ctx::{Ctx, with_pin};
use super::floats::{EarlyFloats, WrapArea};
use super::notes::{NOTE_SEP, NOTE_SEP_W, NoteBox, NoteSeps, v_span};
use super::placed::Placed;
use super::{Block, Border, FloatAlign, Page, ParaLayout, Rect, SectionProps, StoryRef};

/// Where the body paragraph being placed goes across when its text frame keeps it in the flow:
/// its left edge on an odd and on an even page, and its width (`None`: the column's).
#[derive(Clone, Copy)]
pub(crate) struct FrameColumn {
    pub(crate) x: Option<[f32; 2]>,
    pub(crate) w: Option<f32>,
}

#[derive(Clone)]
pub(crate) struct PageBuilder<'a> {
    pub(crate) pages: Vec<Page>,
    pub(crate) sect: &'a SectionProps,
    /// The current document section's numbering format, even when reflow uses first-section page geometry.
    pub(crate) page_format: wordcraft_doc::section::NumFormat,
    pub(crate) sect_idx: usize,
    pub(crate) col: usize,
    pub(crate) cols: Vec<(f32, f32)>,
    pub(crate) y: f32,
    pub(crate) top: f32,
    /// The body's top on this page: `top` moves down below the text when a continuous section
    /// starts mid-page.
    pub(crate) page_top: f32,
    pub(crate) bottom: f32,
    pub(crate) number: u32,
    pub(crate) web: bool,
    /// Footnotes waiting for the bottom of the current page (first the rest of notes continued
    /// from the page before).
    pub(crate) notes: Vec<NoteBox>,
    /// The parts of footnotes that didn't fit on their page, continued on the next one.
    pub(crate) carry: Vec<NoteBox>,
    /// The bottom of the text above an empty mark closing the section that stayed on this full
    /// page without room for it: the footnotes are placed as if the mark weren't there, as in
    /// Word (#3974).
    pub(crate) mark_floor: Option<f32>,
    /// Page bottom before footnotes took space.
    pub(crate) orig_bottom: f32,
    /// The paragraph above: its style, contextual spacing, space after, whether that is automatic
    /// and whether it is a list item.
    pub(crate) prev: Option<(String, bool, f32, bool, bool)>,
    /// The previous paragraph ended with a page break (its mark stayed with the break): the next
    /// paragraph, first on the new page, gets no space before (Word).
    pub(crate) after_break_mark: bool,
    /// A continuous section started on this page right under the paragraph above (`prev`): not
    /// under a taller column of the section before.
    pub(crate) prev_at_top: bool,
    /// Where the last paragraph, whose mark is hidden, ended: the next one goes on from there.
    pub(crate) joint: Option<Joint>,
    /// The next section starts on a new page: this section's closing mark, when empty, needs no
    /// room (Word leaves it on a full page rather than starting a page for it).
    pub(crate) next_starts_page: bool,
    /// The number the next page takes instead of counting on: a section restarting its
    /// numbering, possibly at 0 (a cover page numbered 0).
    pub(crate) restart_at: Option<u32>,
    /// Wrap areas of floating objects on this page (see [`wrap_area`]).
    pub(crate) excl: Vec<WrapArea>,
    /// Wrap areas of the floating tables on this page, which others may not overlap.
    pub(crate) float_tables: Vec<Rect>,
    /// Line numbering counter.
    pub(crate) line_no: u32,
    /// Index of the first body item of the current page (vertical alignment shifts from here).
    pub(crate) page_items_start: usize,
    /// Where each top-level block after the first starts on the current page: its first item's
    /// index counted after the items behind the text (justified vertical alignment spreads the
    /// blocks apart there).
    pub(crate) block_marks: Vec<usize>,
    /// The vertical alignment of the section the current page started in: a page finished when
    /// the next section starts is aligned as its own section asks, not the next one.
    pub(crate) page_valign: wordcraft_doc::section::PageVAlign,
    /// The document's own footnote separators, laid out for the section's text width.
    pub(crate) seps: NoteSeps,
    /// Where the last paragraph's lines ended: page count, column and y (none after one that drew
    /// no box, all on a line it shares: the next member of its border group doesn't join it).
    pub(crate) para_end: Option<(usize, usize, f32)>,
    /// The end of a border group whose member placed last ends this page or column so far
    /// ([`group_end`]): put on the page as it is left, the next member then starting the next
    /// page or column with a top border of its own (Word ends a group there); and how far down it
    /// reaches.
    pub(crate) group_close: (Vec<Placed>, f32),
    /// Per page: how many items were inserted at the front of its list (behind the text), so a
    /// [`Snap`] can take them out again.
    pub(crate) behind: Vec<usize>,
    /// Per page: the items of its floating objects that are not behind the text (indices counted
    /// after the items behind it), drawn over all of its text once it is laid out
    /// ([`PageBuilder::raise_front`]).
    pub(crate) front: Vec<Vec<std::ops::Range<usize>>>,
    /// The bottom of the tallest column on the current page before the current one.
    pub(crate) max_y: f32,
    /// The bottom of the lowest line or table row placed on the current page (without the space
    /// after it).
    pub(crate) content_bottom: f32,
    /// Balancing columns: (page index, column height) — that page's columns end `height` below
    /// the top of the section on it.
    pub(crate) balance: Option<(usize, f32)>,
    /// Balancing without the strict widow/orphan and keep rules of Word 2013's layout (#6821): the
    /// last try when even the full column height does not hold the text with them.
    pub(crate) relaxed: bool,
    /// The page with the last explicit column break.
    pub(crate) col_break_page: Option<usize>,
    /// The section's footnotes go right below its text, not at the page bottom ...
    pub(crate) sect_beneath: bool,
    /// ... and so do the current page's (set as the page starts).
    pub(crate) beneath: bool,
    /// Top of the footer of the pages being started: a footer reaching above the bottom margin
    /// pushes the body up (`f32::MAX`: no footer).
    pub(crate) foot_top: f32,
    /// How low the last line's leading may reach on the current page: the bottom margin, or the
    /// top of a footer reaching above it (set as the page starts, from that page's footer).
    pub(crate) leading_floor: f32,
    /// The wrap areas pages start with ([`EarlyFloats`]) ...
    pub(crate) early: &'a EarlyFloats,
    /// ... and how many of the current page's `excl` they are (its first ones).
    pub(crate) seeded: usize,
    /// The wrap areas of the page-anchored body text frames on the current page. Text at the top
    /// of a column that one of them reaches into gains room by moving on.
    pub(crate) framed: Vec<Rect>,
    /// No layout pass follows for floats found above their anchors: each is kept clear of the
    /// text laid out before it ([`settle_early`]).
    pub(crate) settle: bool,
    /// The lines between the columns of the section on the current page, drawn once its text
    /// there is laid out ([`PageBuilder::close_column_lines`]).
    pub(crate) column_lines: Option<ColumnLines>,
    /// Set while a framed paragraph is placed in the flow: it takes the column's place across.
    pub(crate) frame_column: Option<FrameColumn>,
}

/// Where the lines between a section's columns go on a page: the page, the top of the section's
/// text there (the body's top, or below the text before a continuous section break), and each
/// line's x.
#[derive(Clone, Debug)]
pub(crate) struct ColumnLines {
    page: usize,
    top: f32,
    xs: Vec<f32>,
    /// The first top-level block of the section's text on the page: its text is the page's
    /// items from there on.
    first_block: usize,
}

/// Page borders, measured from the page edge (Word's default), so they surround the header,
/// footer and line numbers. The first items of every printed page.
pub(crate) fn page_border_rules(s: &SectionProps) -> Vec<Placed> {
    let mut v = Vec::new();
    if let Some(b) = &s.page_borders {
        let sp = |e: &Option<Border>| e.map(|x| x.space).unwrap_or(24.0);
        let (x0, x1, y0, y1) = (sp(&b.left), s.page_w - sp(&b.right), sp(&b.top), s.page_h - sp(&b.bottom));
        box_rules(&mut v, (x0, y0, x1, y1), [b.top, b.bottom, b.left, b.right], [false; 2]);
    }
    v
}

impl PageBuilder<'_> {
    /// Space footnotes take at the bottom of the page.
    pub(crate) fn notes_h(&self) -> f32 {
        self.stack_h(&self.notes)
    }
    /// The height of a page's note area holding `notes`, with its separator.
    fn stack_h(&self, notes: &[NoteBox]) -> f32 {
        match notes.first() {
            None => 0.0,
            Some(first) => self.seps.sep_h(first.cont) + notes.iter().map(|n| n.h).sum::<f32>(),
        }
    }
    /// The lowest bottom of the body text and tables on the current page.
    pub(crate) fn body_floor(&self) -> f32 {
        let Some(pg) = self.pages.last() else { return self.top };
        pg.items
            .iter()
            .skip(self.page_items_start)
            .filter(|it| matches!(it, Placed::Lines { story: StoryRef::Body, .. } | Placed::Cell { story: StoryRef::Body, .. }))
            .map(|it| v_span(it).1)
            .fold(self.top, f32::max)
    }
    /// Where the page's text ends (an empty section mark kept without room doesn't count, #3974),
    /// where the note area starts at the highest, below it (a page of continued notes alone: at
    /// its top), and whether the notes fit from there: else they continue on the next page.
    fn note_area(&self) -> (f32, f32, bool) {
        let floor = self.mark_floor.unwrap_or_else(|| self.body_floor());
        let area = self.bottom.max(floor);
        (floor, area, self.notes_h() <= self.orig_bottom - area + 0.01)
    }
    /// Place the collected footnotes at the bottom of the current page. When they don't all fit
    /// below the body (`bottom`), the note that doesn't is split at a line and its rest, with
    /// the notes after it, continues on the next page.
    pub(crate) fn flush_notes(&mut self) {
        let (floor, area, fits) = self.note_area();
        self.mark_floor = None;
        if self.notes.is_empty() {
            return;
        }
        let total = self.notes_h();
        let x = self.sect.margin_left + self.sect.gutter;
        let mut top = match (fits, self.beneath) {
            (false, _) => area,
            // Below the page's last line of text.
            (true, true) => floor.min(self.orig_bottom - total),
            (true, false) => self.orig_bottom - total,
        };
        let notes = std::mem::take(&mut self.notes);
        // A page that starts with a continued note gets the continuation separator.
        let cont = notes.first().is_some_and(|n| n.cont);
        let mut y = top + self.seps.sep_h(cont);
        let mut placed = Vec::new();
        // Where the continuation notice goes, below a note that continues on the next page.
        let mut notice_y = None;
        // The bottom of what is placed (with the notice).
        let mut end = y;
        let mut rest = notes.into_iter();
        while let Some(n) = rest.next() {
            let room = self.orig_bottom - y;
            if fits || n.h <= room + 0.01 {
                let ny = y;
                y += n.h;
                end = y;
                placed.push((n, ny));
                continue;
            }
            // Split at the last line that fits with the notice below it. The page's first note
            // always leaves something here (its first line, or all of it if it can't be split),
            // so continuing ends.
            let first = placed.is_empty();
            // Widow/orphan control in the note keeps two of a paragraph's lines on either side;
            // the page's first note gives that up before it gives up the page's room.
            let room = room - self.seps.notice_h();
            let fit = |cuts: Vec<f32>| cuts.into_iter().rev().find(|&c| c <= room + 0.01);
            let cut = fit(n.kept_cuts()).or_else(|| if first { fit(n.cuts()).or(n.cuts().first().copied()) } else { None });
            match cut {
                Some(c) => {
                    let (head, tail) = n.split(c);
                    notice_y = Some(y + head.h);
                    end = y + head.h + self.seps.notice_h();
                    placed.push((head, y));
                    self.carry.push(tail);
                }
                None if first => {
                    end = y + n.h;
                    placed.push((n, y));
                }
                None => self.carry.push(n),
            }
            self.carry.extend(rest.by_ref());
            break;
        }
        // Notes that continue on the next page still end on the bottom margin, the room left
        // going above the separator (Word for Mac 16.114.4), unless they go beneath the text.
        if !fits && !self.beneath {
            let shift = (self.orig_bottom - end).max(0.0);
            top += shift;
            notice_y = notice_y.map(|ny| ny + shift);
            for (_, ny) in &mut placed {
                *ny += shift;
            }
        }
        if let Some(pg) = self.pages.last_mut() {
            match if cont { &self.seps.cont } else { &self.seps.sep } {
                Some((items, _)) => pg.items.extend(items.iter().cloned().map(|mut it| {
                    it.translate(x, top);
                    it
                })),
                None => {
                    let len = if cont { self.sect.text_width() } else { NOTE_SEP_W };
                    let sy = top + NOTE_SEP / 2.0;
                    pg.items.push(Placed::Rule { x0: x, y0: sy, x1: x + len, y1: sy, border: Border::single(0.5) });
                }
            }
            for (n, ny) in placed {
                for mut it in n.items {
                    it.translate(x, ny);
                    pg.items.push(it);
                }
            }
            if let (Some(ny), Some((items, _))) = (notice_y, &self.seps.notice) {
                pg.items.extend(items.iter().cloned().map(|mut it| {
                    it.translate(x, ny);
                    it
                }));
            }
        }
    }
    /// A top-level block starts here (see `block_marks`).
    pub(crate) fn mark_block(&mut self) {
        if let Some(pg) = self.pages.last() {
            let behind = self.behind.last().copied().unwrap_or(0);
            self.block_marks.push(pg.items.len().saturating_sub(behind));
        }
    }
    /// Takes back the mark of a block that has placed nothing yet: it goes on from the line of
    /// the block before (#3986), and justified vertical alignment keeps the two together.
    pub(crate) fn unmark_block(&mut self) {
        if let Some(pg) = self.pages.last() {
            let behind = self.behind.last().copied().unwrap_or(0);
            if self.block_marks.last() == Some(&pg.items.len().saturating_sub(behind)) {
                self.block_marks.pop();
            }
        }
    }
    /// Justified vertical alignment: share the room left below the page's text out equally
    /// between the gaps of its blocks, so the last line sits on the bottom margin (above the
    /// footnotes). A page with one block, or several columns, stays at the top.
    fn justify_page(&mut self) {
        if self.web || self.cols.len() > 1 {
            return;
        }
        let behind = self.behind.last().copied().unwrap_or(0);
        let first = self.page_items_start;
        // The room is measured below the last paragraph's space after: Word for Mac 16.113.4 keeps
        // it inside the justified height (72 pt after leaves the last line 72 pt above the margin).
        let space = (self.orig_bottom - self.notes_h() - self.y).max(0.0);
        let Some(pg) = self.pages.last_mut() else { return };
        let front = pg.items.len().saturating_sub(behind);
        // Blocks that moved on to the next page whole leave a mark at the end: not a gap here.
        let mut cuts: Vec<usize> = self.block_marks.iter().copied().filter(|&m| m > first && m < front).collect();
        cuts.sort_unstable();
        cuts.dedup();
        if cuts.is_empty() || space <= 0.0 {
            return;
        }
        let gap = space / cuts.len() as f32;
        for (i, it) in pg.items.iter_mut().enumerate().skip(behind.saturating_add(first)) {
            let k = cuts.partition_point(|&c| c <= i.saturating_sub(behind));
            if k > 0 {
                it.translate(0.0, gap * k as f32);
            }
        }
    }
    /// Section vertical alignment: move the page's body down (centre/bottom), or spread its
    /// blocks out (justified).
    pub(crate) fn apply_valign(&mut self) {
        let k = match self.page_valign {
            wordcraft_doc::section::PageVAlign::Top => return,
            wordcraft_doc::section::PageVAlign::Justify => return self.justify_page(),
            wordcraft_doc::section::PageVAlign::Center => 0.5,
            wordcraft_doc::section::PageVAlign::Bottom => 1.0,
        };
        if self.web {
            return;
        }
        let space = (self.orig_bottom - self.notes_h() - self.y).max(0.0) * k;
        let start = self.page_items_start;
        if let Some(pg) = self.pages.last_mut() {
            for it in pg.items.iter_mut().skip(start) {
                it.translate(0.0, space);
            }
        }
    }
    /// Takes back the page a page break has just started while nothing is on it, so a page start
    /// that follows (a next-page section) doesn't leave it blank: Word keeps the break's mark on
    /// the page before, and starts one page.
    pub(crate) fn take_back_break_page(&mut self) -> bool {
        let empty = self.after_break_mark
            && self.at_top()
            && self.notes.is_empty()
            && self.pages.len() > 1
            && self.pages.last().is_some_and(|p| p.items.len() == self.page_items_start);
        if !empty {
            return false;
        }
        self.pages.pop();
        self.behind.pop();
        self.front.pop();
        self.number = self.number.saturating_sub(1);
        self.after_break_mark = false;
        // The page before was aligned when it was left: nothing on it moves again.
        self.page_items_start = self.pages.last().map_or(0, |p| p.items.len());
        true
    }
    /// Draw each page's floating objects that are not behind the text over all of its text, in
    /// their own order: Word draws them on top, and the shading, borders and lines of the
    /// paragraphs and tables after their anchor would otherwise cover them (#5534). Once all
    /// pages are laid out, so going back to a [`Snap`] still finds the items where they went.
    /// Their place in reading order stays in [`Page::reading`].
    pub(crate) fn raise_front(&mut self) {
        for ((pg, ranges), behind) in self.pages.iter_mut().zip(&mut self.front).zip(&self.behind) {
            if ranges.is_empty() {
                continue;
            }
            let mut raised = vec![false; pg.items.len()];
            for r in ranges.drain(..) {
                let (start, end) = (r.start.saturating_add(*behind), r.end.saturating_add(*behind));
                raised.get_mut(start..end.min(pg.items.len())).into_iter().flatten().for_each(|f| *f = true);
            }
            let (top, under): (Vec<_>, Vec<_>) = std::mem::take(&mut pg.items).into_iter().zip(raised).enumerate().partition(|(_, (_, up))| *up);
            (pg.reading, pg.items) = under.into_iter().chain(top).map(|(at, (it, _))| (at, it)).unzip();
        }
    }
    /// Finish the current page: the lines between its columns, its vertical alignment and its
    /// footnotes, placed with the section state in effect (margins, gutter, separators).
    /// `new_page` starts with this; after it has run, `new_page` finds nothing left to finish.
    pub(crate) fn finish_page(&mut self) {
        self.close_group();
        self.close_column_lines();
        self.apply_valign();
        // The page is aligned once: finishing it again before it is left moves nothing twice.
        self.page_valign = wordcraft_doc::section::PageVAlign::Top;
        self.flush_notes();
    }
    pub(crate) fn new_page(&mut self, first_block: usize, body_top: f32) {
        self.finish_page();
        self.beneath = self.sect_beneath;
        self.excl.clear();
        // Floats placed above their anchors further down this page are known from its start.
        let early = self.early;
        self.excl.extend(early.get(&self.pages.len()).into_iter().flatten().map(|(_, _, a)| a.clone()));
        self.seeded = self.excl.len();
        self.framed.clear();
        self.float_tables.clear();
        if self.sect.line_numbers.as_ref().is_some_and(|l| l.restart == wordcraft_doc::section::LineNumberRestart::Page) {
            self.line_no = 0;
        }
        let s = self.sect;
        self.number = self.restart_at.take().unwrap_or_else(|| self.number.saturating_add(1));
        let (w, h) = if self.web { (s.page_w, f32::MAX / 4.0) } else { (s.page_w, s.page_h) };
        let bottom = self.body_bottom(body_top);
        self.leading_floor = self.leading_floor();
        let body = Rect::new(s.margin_left + s.gutter, body_top, s.text_width(), (bottom - body_top).max(36.0));
        let mut decor = Vec::new();
        if !self.web {
            decor = page_border_rules(s);
        }
        self.page_items_start = decor.len();
        self.block_marks.clear();
        self.page_valign = s.valign;
        self.pages.push(Page {
            w,
            h,
            section: self.sect_idx,
            number: self.number,
            body,
            first_block,
            items: decor,
            sect_frames: vec![(self.sect_idx, std::sync::Arc::new(s.clone()))],
            ..Default::default()
        });
        self.behind.push(0);
        self.front.push(Vec::new());
        self.col = 0;
        self.cols = s.column_boxes();
        self.top = body_top;
        self.page_top = body_top;
        // The paragraph above stayed on the page before.
        self.prev_at_top = false;
        self.bottom = if self.web { f32::MAX / 8.0 } else { bottom };
        self.orig_bottom = self.bottom;
        self.y = self.top;
        // Notes continued from the page before come first in this page's note area.
        // (`cap_columns` below keeps the columns above them.)
        if !self.carry.is_empty() && !self.web {
            self.notes = std::mem::take(&mut self.carry);
        }
        self.max_y = self.top;
        self.content_bottom = self.top;
        self.cap_columns();
        self.open_column_lines(first_block);
    }
    /// Start the lines between the current section's columns at `top` on this page, when it has
    /// them (Line between, `w:sep`).
    pub(crate) fn open_column_lines(&mut self, first_block: usize) {
        let s = self.sect;
        if self.web || !s.columns.separator || s.columns.count < 2 || self.pages.is_empty() {
            self.column_lines = None;
            return;
        }
        let xs = s
            .column_boxes()
            .windows(2)
            .filter_map(|w| match w {
                // Midway across the space between neighbours (leftwards in an RTL section).
                [(ax, aw), (bx, bw)] => Some(s.margin_left + s.gutter + if bx >= ax { (ax + aw + bx) / 2.0 } else { (bx + bw + ax) / 2.0 }),
                _ => None,
            })
            .collect();
        self.column_lines = Some(ColumnLines { page: self.pages.len() - 1, top: self.top, xs, first_block });
    }
    /// Draw the lines between the columns of the section's text on its page, from the top of
    /// that text to the bottom of its tallest column, as Word does: a continuous section in the
    /// middle of a page (columns for selected text, #5178) gets lines its own height, and a
    /// section with no text on the page none (space before alone included). They span the text's
    /// lines and table cells, not the space before its first paragraph or after its last. Called
    /// when the page or the section ends there, so the page's text below the section's top is the
    /// section's.
    pub(crate) fn close_column_lines(&mut self) {
        let Some(c) = self.column_lines.take() else { return };
        if c.page + 1 != self.pages.len() {
            return;
        }
        let flow_bottom = self.text_bottom();
        let Some(pg) = self.pages.get_mut(c.page) else { return };
        let Some((top, bottom)) = text_extent(&pg.items, c.first_block) else { return };
        let (top, bottom) = (top.max(c.top), bottom.min(flow_bottom));
        if bottom <= top + 0.5 {
            return;
        }
        pg.items.extend(c.xs.iter().map(|&x| Placed::Rule { x0: x, y0: top, x1: x, y1: bottom, border: Border::single(0.5) }));
    }
    /// Where the columns end on this page: the page bottom above its footnotes, or higher up
    /// when the columns are balanced.
    pub(crate) fn cap_columns(&mut self) {
        self.bottom = self.uncapped_bottom();
        if let Some((page, h)) = self.balance
            && page + 1 == self.pages.len()
        {
            self.bottom = self.bottom.min(self.top + h);
        }
    }
    /// Whether the body ends at the bottom margin, or at the top of a footer that reaches above
    /// it: the page's last multiple-spaced line may leave its leading there (see `hang_room`).
    /// Word lets it run past the footer's top as into the margin, whatever the footer holds (a
    /// page number, several lines of text, an empty paragraph): only the text has to end above it.
    pub(crate) fn at_margin(&self) -> bool {
        self.bottom >= self.leading_floor - 0.01
    }
    /// The bottom of the body on a page started with its body at `body_top`: a footer taller than
    /// the bottom margin pushes it up (Word: no gap), leaving it at least a little room. A
    /// negative bottom margin is exact: the body ends at its size and the footer overlaps it.
    fn body_bottom(&self, body_top: f32) -> f32 {
        if self.sect.margin_bottom < 0.0 {
            return self.sect.page_h + self.sect.margin_bottom;
        }
        // ODF keeps the footer's spacing above a footer too tall for the bottom margin.
        let gap = if self.sect.footer_gap.is_finite() { self.sect.footer_gap.clamp(0.0, 1584.0) } else { 0.0 };
        (self.sect.page_h - self.sect.margin_bottom).min((self.foot_top - gap).max(body_top + 36.0))
    }
    /// The room for text in the next column, or on the page [`Self::advance`] starts after the
    /// last: there, below its body top (`body_top`) and above its footer and the notes carried
    /// onto it (#3907 CodeRabbit: a different first page's header or footer doesn't shrink it).
    pub(crate) fn next_room(&self, body_top: f32) -> f32 {
        if self.col + 1 < self.cols.len() {
            self.uncapped_bottom() - self.top
        } else if self.web {
            f32::MAX / 8.0 - body_top
        } else {
            self.body_bottom(body_top) - self.stack_h(&self.carry) - body_top
        }
    }
    /// How far a last line's leading may hang below the body: where [`Self::at_margin`] lets it,
    /// into the bottom margin and past the top of a footer (#8345), but not past the page edge.
    /// None in balanced columns shorter than the page (`at_margin` is false there): a pass fits
    /// only when every line's whole box does. Columns as tall as the page keep it.
    pub(crate) fn hang_room(&self) -> f32 {
        if !self.at_margin() {
            return 0.0;
        }
        (self.sect.page_h - self.bottom).max(0.0)
    }
    /// [`Self::hang_room`] where [`Self::next_room`] measures: none with notes carried onto the
    /// page (or about to be, when this one is left), nor above a footer kept clear of the text (ODF).
    pub(crate) fn next_hang_room(&self, body_top: f32) -> f32 {
        if self.web || self.col + 1 < self.cols.len() {
            return if self.notes.is_empty() { self.hang_room() } else { 0.0 };
        }
        let bottom = self.body_bottom(body_top);
        if !self.carry.is_empty() || bottom < self.leading_floor() - 0.01 || !(self.notes.is_empty() || self.note_area().2) {
            return 0.0;
        }
        (self.sect.page_h - bottom).max(0.0)
    }
    /// The bottom margin's top, or that of a footer reaching above it, on a page started now.
    fn leading_floor(&self) -> f32 {
        (self.sect.page_h - self.sect.margin_bottom.abs()).min(self.foot_top)
    }
    /// The bottom of the columns without balancing: above the footnotes.
    pub(crate) fn uncapped_bottom(&self) -> f32 {
        self.orig_bottom - self.notes_h()
    }
    /// Below the text on this page: the tallest column's bottom.
    pub(crate) fn text_bottom(&self) -> f32 {
        self.max_y.max(self.y)
    }
    /// The left edge of the text being placed: the column's, or a flowing text frame's.
    pub(crate) fn col_x(&self) -> f32 {
        match self.frame_column.and_then(|f| f.x) {
            Some([odd, even]) => {
                if self.number.is_multiple_of(2) {
                    even
                } else {
                    odd
                }
            }
            None => self.column_x(),
        }
    }
    pub(crate) fn column_x(&self) -> f32 {
        self.sect.margin_left + self.sect.gutter + self.cols.get(self.col).map(|c| c.0).unwrap_or(0.0)
    }
    pub(crate) fn col_w(&self) -> f32 {
        if let Some(w) = self.frame_column.and_then(|f| f.w) {
            return w;
        }
        self.cols.get(self.col).map(|c| c.1).unwrap_or_else(|| self.sect.text_width())
    }
    pub(crate) fn at_top(&self) -> bool {
        self.y <= self.top + 0.01
    }
    /// At the top with nothing above on this page, so moving on gains no room. A continuous
    /// section starting mid-page is at its top but not fresh: what doesn't fit there goes to the
    /// next page (#3907).
    /// `reach` is how far the text reaches past the column's left and right edges (a paragraph's
    /// negative indents).
    pub(crate) fn fresh(&self, reach: (f32, f32)) -> bool {
        self.at_page_top() && !self.framed_here(reach)
    }
    /// At the top of the page's text with nothing placed above it. A page-anchored frame is not
    /// content above it: a paragraph with a page break before needs no new page for one.
    pub(crate) fn at_page_top(&self) -> bool {
        self.at_top() && self.top <= self.page_top + 0.01
    }
    /// A page-anchored body text frame's wrap area reaches into the current column's text,
    /// widened by `reach` on the left and right.
    fn framed_here(&self, (left, right): (f32, f32)) -> bool {
        let (x0, x1) = (self.col_x() - left, self.col_x() + self.col_w() + right);
        self.framed.iter().any(|r| r.x < x1 && r.right() > x0 && r.y < self.bottom && r.bottom() > self.y)
    }
    /// Move to the next column or page.
    pub(crate) fn advance(&mut self, block: usize, body_top: f32) {
        if self.col + 1 < self.cols.len() {
            self.close_group();
            self.max_y = self.max_y.max(self.y);
            self.col += 1;
            self.y = self.top;
        } else {
            self.new_page(block, body_top);
        }
    }
    /// The room the open border group's closing rule takes below its box (see `group_close`).
    pub(crate) fn rule_room(&self) -> f32 {
        self.para_end.filter(|_| !self.group_close.0.is_empty()).map_or(0.0, |(_, _, end)| self.group_close.1 - end)
    }
    /// The open border group's box goes on down to `end`, the bottom of a line it shares with a
    /// taller member: moves its pending close there, and returns the sides and shading between.
    pub(crate) fn stretch_group(&mut self, end: f32) -> Vec<Placed> {
        let (close, reach) = &mut self.group_close;
        let Some((_, _, old)) = self.para_end.as_mut().filter(|e| !close.is_empty() && end > e.2) else { return Vec::new() };
        let by = end - *old;
        (*old, *reach) = (end, *reach + by);
        stretch_end(close, by)
    }
    /// Ends a border group left open on the page or column being left (see `group_close`).
    pub(crate) fn close_group(&mut self) {
        let room = self.rule_room();
        let (close, reach) = std::mem::take(&mut self.group_close);
        if close.is_empty() {
            return;
        }
        // The column ends below the closing band, and the last member's space after below that:
        // vertical alignment and the next section's start count both.
        self.y = (self.y + room).max(reach);
        let behind = self.behind.last().copied().unwrap_or(0);
        let Some(pg) = self.pages.last_mut() else { return };
        let (end, n) = (pg.items.len().saturating_sub(behind), close.len());
        pg.items.extend(close);
        // Web view's one page is never justified (and has every block's mark).
        if self.web {
            return;
        }
        // A block that moved on whole left its mark at the end: it stays there, not a gap for
        // justified vertical alignment.
        self.block_marks.iter_mut().filter(|m| **m == end).for_each(|m| *m = m.saturating_add(n));
    }
    pub(crate) fn page(&mut self) -> Option<&mut Page> {
        self.pages.last_mut()
    }
}

/// The top of the highest and the bottom of the lowest body text line or table cell among
/// `items` of top-level blocks from `first_block` on (the space before and after paragraphs left
/// out), `None` when there are none. Lines in table cells count by their cell's box, which clips
/// what overflows an exact row height. Items are picked by the block they belong to, not by their
/// order (objects behind the text go first) or place (a floating table of an earlier section can
/// sit lower).
fn text_extent(items: &[Placed], first_block: usize) -> Option<(f32, f32)> {
    let ours = |path: &wordcraft_doc::Path| path.0.first().is_some_and(|b| *b as usize >= first_block);
    items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, y, para, l0, l1, .. } if path.depth() == 0 && ours(path) => {
                Some((*y, item_bottom(*y, para, *l0, *l1)?))
            }
            Placed::Cell { story: StoryRef::Body, table, rect, .. } if ours(table) => Some((rect.y, rect.bottom())),
            _ => None,
        })
        .filter(|(t, b)| t.is_finite() && b.is_finite())
        .reduce(|(t0, b0), (t1, b1)| (t0.min(t1), b0.max(b1)))
}

pub(crate) fn item_bottom(y: f32, para: &ParaLayout, l0: usize, l1: usize) -> Option<f32> {
    let f = para.lines.get(l0)?;
    let l = para.lines.get(l1.checked_sub(1)?)?;
    Some(y + l.top + l.height - f.top)
}

/// Where body text starts: the top margin, or below the header if it's taller. A negative top
/// margin is exact (ECMA-376 §17.6.11): the text starts at its size and the header overlaps it.
pub(crate) fn body_top_for(ctx: &mut Ctx, sect: &SectionProps, header: Option<u32>) -> f32 {
    if sect.margin_top < 0.0 {
        return -sect.margin_top;
    }
    let Some(id) = header else { return sect.margin_top };
    let Some(part) = ctx.doc.parts.get(&id) else { return sect.margin_top };
    let blocks = part.blocks.clone();
    // Placed as `headers_footers` draws it, so page-relative floats wrap the same way.
    let frame = PageFrame { sect, margin_area: None, origin: (sect.margin_left + sect.gutter, sect.header), number: 1, mirror: ctx.mirror };
    let track = std::mem::replace(&mut ctx.track_totals, false);
    let (h, ..) = with_pin(ctx, id, sect, 1, None, |ctx| {
        layout_box(ctx, BoxInput::other(StoryRef::Part(id), &blocks, sect.text_width(), 0, Some(frame))).height
    });
    ctx.track_totals = track;
    // Word starts the body right below a header that reaches past the top margin, no gap;
    // ODF keeps the header's spacing.
    let gap = if sect.header_gap.is_finite() { sect.header_gap.clamp(0.0, 1584.0) } else { 0.0 };
    sect.margin_top.max(sect.header + h + gap)
}

/// Where the footer starts (as `headers_footers` places it), `f32::MAX` without one.
pub(crate) fn foot_top_for(ctx: &mut Ctx, sect: &SectionProps, footer: Option<u32>) -> f32 {
    let Some(part) = footer.and_then(|id| ctx.doc.parts.get(&id).map(|p| (id, p))) else { return f32::MAX };
    let (id, blocks) = (part.0, part.1.blocks.clone());
    // A page total in the footer is filled in after pagination, like the header's: it doesn't
    // make the body lay out again.
    let track = std::mem::replace(&mut ctx.track_totals, false);
    let (laid, ..) =
        with_pin(ctx, id, sect, 1, None, |ctx| layout_box(ctx, BoxInput::other(StoryRef::Part(id), &blocks, sect.text_width(), 0, None)));
    ctx.track_totals = track;
    let top = sect.page_h - sect.footer - laid.height;
    // Flow-table strokes extend above their cell boxes. Floating decorations keep their wrap rules.
    let flow_cells: Vec<_> = laid
        .items
        .iter()
        .filter_map(|item| match item {
            Placed::Cell { rect, table, story: own, .. }
                if *own == StoryRef::Part(id)
                    && table.0.len() == 1
                    && table
                        .0
                        .first()
                        .and_then(|i| blocks.get(*i as usize))
                        .is_some_and(|b| matches!(&**b, Block::Table(t) if t.props.float.is_none())) =>
            {
                Some(rect)
            }
            _ => None,
        })
        .collect();
    laid.items
        .iter()
        .filter_map(|item| match item {
            Placed::Rule { x0, x1, y0, y1, border }
                if border.is_visible()
                    && (y0 - y1).abs() < 0.01
                    && flow_cells.iter().any(|r| (r.y - y0).abs() < 0.01 && *x0 <= r.x + 0.01 && *x1 >= r.right() - 0.01) =>
            {
                Some(top + y0 - border.width / 2.0)
            }
            _ => None,
        })
        .fold(top - laid.reach_above, f32::min)
}

/// Where a box of laid-out items sits on its page, for floating objects positioned relative to
/// the page or its margins.
#[derive(Clone, Copy)]
pub(crate) struct PageFrame<'a> {
    pub(crate) sect: &'a SectionProps,
    /// Override the Margin anchor area (its top and bottom) with the rendered body's, without
    /// changing the declared margin bands: a header or footer that reaches past its margin moves
    /// the area Word measures from (#2485).
    pub(crate) margin_area: Option<(f32, f32)>,
    /// Page position of the box's (0, 0); (0, 0) for body text.
    pub(crate) origin: (f32, f32),
    /// The page's number: inside and outside are left and right on odd pages, the other way
    /// round on even ones.
    pub(crate) number: u32,
    /// Whether an even page is mirrored ([`mirror_even_pages`]).
    pub(crate) mirror: bool,
}

impl PageFrame<'_> {
    pub(crate) fn even(&self) -> bool {
        self.number.is_multiple_of(2)
    }

    /// The widths of the page's left and right margins (the gutter is on the inside), and how
    /// far [`mirror_even_pages`] moves what is laid out on it.
    pub(crate) fn sides(&self) -> (f32, f32, f32) {
        let (inside, outside) = (self.sect.margin_left + self.sect.gutter, self.sect.margin_right);
        let shift = outside - inside;
        if self.mirror && self.even() && shift.is_finite() { (outside, inside, shift) } else { (inside, outside, 0.0) }
    }

    /// Alignment `a` across the page: inside and outside become right and left on an even page.
    pub(crate) fn h_align(frame: Option<&Self>, a: Option<FloatAlign>) -> Option<FloatAlign> {
        match a {
            Some(FloatAlign::Inside) if frame.is_some_and(Self::even) => Some(FloatAlign::End),
            Some(FloatAlign::Outside) if frame.is_some_and(Self::even) => Some(FloatAlign::Start),
            a => a,
        }
    }
}

/// The Margin anchor area down the page, start and extent: the rendered body when `f` has one
/// (both edges: Word centres a header picture between the body's top and the footer's top, not
/// down to the declared bottom margin), else the declared margins; at least 18 pt, as
/// [`SectionProps::text_height`].
pub(crate) fn margin_y(f: &PageFrame) -> (f32, f32) {
    let s = f.sect;
    match f.margin_area {
        Some((top, bottom)) => (top, (bottom - top).max(18.0)),
        None => (s.margin_top.abs(), s.text_height()),
    }
}

/// The page `pb` is filling, for placing floating objects on it (`mirror`: [`Ctx::mirror`]).
pub(crate) fn page_frame<'a>(pb: &PageBuilder<'a>, mirror: bool) -> PageFrame<'a> {
    PageFrame { sect: pb.sect, margin_area: None, origin: (0.0, 0.0), number: pb.number, mirror }
}
