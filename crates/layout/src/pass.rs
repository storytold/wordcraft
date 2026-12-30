use std::collections::VecDeque;

use super::cache::{LayoutCache, Totals, env_hash, hash_of};
use super::ctx::{Ctx, Pass, with_pct_base};
use super::fields::{BOOKMARK_NOT_DEFINED, BookmarkPages};
use super::floats::{EarlyFloats, WrapArea, early_covered, left_out_objects};
use super::flow::{OutlinePass, place_outline_para, place_para};
use super::headers::{
    HfLinks, bookmark_names, bookmark_pages, headers_footers, headers_footers_refer_to_pages, marks_key, mirror_even_pages, section_side,
};
use super::notes::{MAX_NOTE_PAGES, NoteSeps, note_info, place_endnotes};
use super::page::{PageBuilder, body_top_for, foot_top_for, item_bottom};
use super::placed::Placed;
use super::resume::Run;
use super::table_flow::place_table;
use super::{
    Arc, Block, Counters, DocLayout, Document, FieldCtx, HashMap, InlineObject, LayoutOptions, Page, Paragraph, Path, SectionProps, SectionStart,
    StoryRef, TextDirection, ViewMode, balloons, boxes, para, textbox, vertical,
};
use wordcraft_doc::legacy_form::LegacyForm;

/// How the view lays the document out: `web` for the continuous views, `reflow` for those and
/// the reading view, which both ignore the sections' page geometry.
#[derive(Clone, Copy)]
struct Mode {
    web: bool,
    reflow: bool,
}

impl Mode {
    fn of(view: ViewMode) -> Self {
        let web = matches!(view, ViewMode::Web | ViewMode::Draft | ViewMode::Outline);
        Mode { web, reflow: web || view == ViewMode::Read }
    }
}

/// Where a section's pages start and end: the body below the headers (on the first page, and on
/// the others) and the foot above the footers.
struct Tops {
    body: f32,
    first: f32,
    foot: f32,
    first_foot: f32,
}

/// A section being laid out: its index, its properties as laid out (turned for vertical text),
/// how it starts and its [`Tops`].
struct Sec<'p> {
    si: usize,
    sect: &'p SectionProps,
    page_format: wordcraft_doc::section::NumFormat,
    start: SectionStart,
    tops: Tops,
}

/// Forget cached layouts made for another environment, and what the last pass used.
fn reset_cache(doc: &Document, cache: &mut LayoutCache, opts: &LayoutOptions) {
    let env = env_hash(doc, cache, opts);
    if env != cache.env {
        cache.paras.clear();
        cache.measures.clear();
        cache.env = env;
    }
    cache.used.clear();
}

/// The walk state at the start of a pass, with the note references the body shows and the pages
/// of the bookmarks its `PAGEREF`s show (`None` until output has found them).
fn new_ctx<'a>(
    doc: &'a Document,
    cache: &'a mut LayoutCache,
    opts: &'a LayoutOptions,
    (note_pages, marks, totals): (&HashMap<u32, usize>, Option<&Arc<BookmarkPages>>, &Totals),
) -> Ctx<'a> {
    let notes = note_info(doc, opts.hides_deleted(StoryRef::Body), note_pages);
    let notes_hash = hash_of(&{
        let mut v: Vec<_> = notes.iter().map(|(a, b)| (*a, b.n, b.fmt)).collect();
        v.sort_by_key(|(a, ..)| *a);
        v
    });
    Ctx {
        doc,
        numbering: wordcraft_doc::numbering::NumberingIndex::new(&doc.numbering),
        cache,
        opts,
        hide_deleted: opts.hides_deleted(StoryRef::Body),
        counters: Counters::default(),
        chain_start: None,
        chain_table: None,
        num_log: None,
        fields: FieldCtx {
            page: 1,
            pages: totals.pages,
            section_pages: totals.section(0),
            section: 1,
            notes: Arc::new(notes),
            title: doc.core.title.as_str().into(),
            author: doc.core.creator.as_str().into(),
            filename: opts.filename.clone().unwrap_or_else(|| "".into()),
            filepath: opts.filepath.clone().unwrap_or_else(|| "".into()),
            bookmark_pages: marks.cloned().unwrap_or_default(),
            bookmarks_key: marks_key(marks.map(|m| &**m)),
            output: opts.output_page_refs && marks.is_some(),
            bookmarks: if opts.output_page_refs { Arc::new(bookmark_names(doc)) } else { Arc::default() },
            bookmark_error: opts.bookmark_error.clone().unwrap_or_else(|| BOOKMARK_NOT_DEFINED.into()),
            ..Default::default()
        },
        notes_hash,
        numbers: HashMap::new(),
        eq_count: 0,
        boxes: wordcraft_doc::BoxBudget::default(),
        chains: Default::default(),
        cell_pages: Default::default(),
        grid: para::Grid::default(),
        uses_totals: false,
        track_totals: true,
        pct_base: None,
        quiet_marks: Vec::new(),
        joined: None,
        stacked_marks: Vec::new(),
        mirror: false,
        table_keys: Vec::new(),
        fitted: HashMap::new(),
        header_tables: HashMap::new(),
        footer_wraps: HashMap::new(),
        pin: None,
        floats_above: HashMap::new(),
        hf: Arc::new(HfLinks::new(doc.sections())),
        alphas: Default::default(),
        header_repeats: 0,
    }
}

/// The blocks whose paragraph mark takes no room: the empty paragraph ending a section that a
/// continuous break follows, and empty paragraphs with hidden marks while hidden text is not shown.
fn section_marks(doc: &Document, opts: &LayoutOptions, sections: &[(usize, &SectionProps)]) -> (Vec<usize>, Vec<usize>) {
    let (stacked, mut quiet): (Vec<_>, Vec<_>) = sections
        .windows(2)
        .filter(|w| w[1].1.start == SectionStart::Continuous)
        .map(|w| w[0].0)
        .filter(|end| doc.body.get(*end).and_then(|b| b.as_para()).is_some_and(|p| p.text.is_empty()))
        .partition(|end| {
            // Only a leading run mark is quiet; later marks stack at the page bottom (Word, #3907).
            end.checked_sub(1).and_then(|i| doc.body.get(i)).and_then(|b| b.as_para()).is_some_and(|p| p.section.is_some() && p.text.is_empty())
        });
    if !opts.show_hidden {
        quiet.extend(doc.body.iter().enumerate().filter_map(|(i, b)| {
            b.as_para().filter(|p| p.mark.hidden == Some(true) && p.plain_text().is_empty() && !has_inline_content(doc, opts, p)).map(|_| i)
        }));
    }
    quiet.sort_unstable();
    quiet.dedup();
    (stacked, quiet)
}

/// An in-line picture, shape or chart, a note reference mark, or a field shown as something other
/// than its result, is visible content with no plain text, so its line keeps its room even when
/// the paragraph mark is hidden (#5288). Not one the layout leaves out (a hidden drawing, or one
/// in hidden or deleted text).
fn has_inline_content(doc: &Document, opts: &LayoutOptions, p: &Paragraph) -> bool {
    let left_out = left_out_objects(doc, p, None, opts.show_hidden, opts.hides_deleted(StoryRef::Body));
    // As the paragraph layout shows a field: its code, a legacy check box, a drop-down's entry.
    let shown_field = |o: &InlineObject| match o {
        InlineObject::Field { code, .. } => {
            *code != opts.field_codes
                || o.legacy_form().is_some_and(|f| matches!(f, LegacyForm::CheckBox { .. }) || f.shown_text().is_some_and(|t| !t.is_empty()))
        }
        _ => false,
    };
    p.objects
        .iter()
        .enumerate()
        .any(|(k, o)| !left_out(k) && (matches!(o, InlineObject::NoteRef { .. }) || (o.frame().is_some() && !o.is_floating()) || shown_field(o)))
}

/// The page the continuous views lay out on: the first section's, as wide as the window (and as
/// high in the reading view), with small margins and one column.
fn reflow_sect(first: &SectionProps, opts: &LayoutOptions) -> SectionProps {
    let mut s = first.clone();
    s.page_w = if opts.web_width.is_finite() { opts.web_width.clamp(144.0, 20_000.0) } else { 300.0 };
    if opts.view == ViewMode::Read {
        s.page_h = if opts.read_height.is_finite() { opts.read_height.clamp(144.0, 20_000.0) } else { 500.0 };
        s.margin_bottom = 18.0;
        s.page_borders = None;
        s.line_numbers = None;
    }
    s.margin_left = 18.0;
    s.margin_right = 18.0;
    s.margin_top = 18.0;
    s.gutter = 0.0;
    s.columns = Default::default();
    s.valign = wordcraft_doc::section::PageVAlign::Top;
    s
}

/// What a share of `from` is a share of, across or down, for a floating object drawn on `page` and
/// anchored in section `si` (`None`: a header's or footer's, laid out upright on the page with its section's own frame), in a layout
/// made with `opts`: as layout sized it, on the page frame it placed that section's objects with
/// there ([`Page::sect_frames`]: as wide as the window in the continuous views, on its side in a
/// turned section). Ungrouping a share-sized group works its members' shares out from it (#9830).
pub fn share_base_on(doc: &Document, page: &Page, si: Option<usize>, opts: &LayoutOptions, from: wordcraft_doc::para::SizeFrom, across: bool) -> f32 {
    let sections = doc.sections();
    let sect: &SectionProps = match si {
        // Headers and footers are laid out upright on the page, with its section's own frame.
        None => match sections.get(page.section) {
            Some((_, s)) => s,
            None => return 0.0,
        },
        Some(si) => match page.sect_frames.iter().rev().find(|(s, _)| *s <= si).or_else(|| page.sect_frames.first()) {
            Some((_, s)) => s,
            None => return 0.0,
        },
    };
    let mirror = doc.settings.mirror_margins && !Mode::of(opts.view).reflow;
    crate::floats::share_base(&crate::page::PageFrame { sect, margin_area: None, origin: (0.0, 0.0), number: page.number, mirror }, from, across)
}
fn new_page_builder<'p>(
    sect: &'p SectionProps,
    page_format: wordcraft_doc::section::NumFormat,
    early: &'p EarlyFloats,
    web: bool,
    settle: bool,
) -> PageBuilder {
    PageBuilder {
        pages: Vec::new(),
        sect: Arc::new(sect.clone()),
        page_format,
        sect_idx: 0,
        col: 0,
        cols: Vec::new(),
        y: 0.0,
        top: 0.0,
        page_top: 0.0,
        bottom: 0.0,
        number: 0,
        web,
        notes: Vec::new(),
        carry: Vec::new(),
        mark_floor: None,
        orig_bottom: 0.0,
        prev: None,
        after_break_mark: false,
        prev_at_top: false,
        joint: None,
        next_starts_page: false,
        restart_at: None,
        excl: Vec::new(),
        float_tables: Vec::new(),
        line_no: 0,
        page_items_start: 0,
        block_marks: Vec::new(),
        page_valign: wordcraft_doc::section::PageVAlign::Top,
        seps: NoteSeps::default(),
        para_end: None,
        behind: Vec::new(),
        front: Vec::new(),
        max_y: 0.0,
        content_bottom: 0.0,
        balance: None,
        relaxed: false,
        col_break_page: None,
        sect_beneath: false,
        beneath: false,
        foot_top: f32::MAX,
        leading_floor: 0.0,
        early: Arc::new(early.clone()),
        seeded: 0,
        framed: Vec::new(),
        settle,
        column_lines: None,
        frame_column: None,
    }
}

#[cfg(test)]
pub(super) fn with_flow_page(doc: &Document, test: impl FnOnce(&mut Ctx<'_>, &mut PageBuilder)) {
    let mut cache = LayoutCache::new();
    let opts = LayoutOptions::default();
    let mut ctx = new_ctx(doc, &mut cache, &opts, (&HashMap::new(), None, &Totals::first_guess(1)));
    let sect = &doc.last_section;
    let early = EarlyFloats::new();
    let mut page = new_page_builder(sect, sect.page_num_format, &early, false, false);
    page.new_page(0, sect.margin_top);
    test(&mut ctx, &mut page);
}

/// Endnotes in document order, with the section of their reference; placed at the end of a
/// section that keeps them there, else at the end of the document.
fn endnote_queue(ctx: &Ctx) -> VecDeque<(u32, usize)> {
    let mut ids: Vec<(u32, u32, usize)> = ctx
        .fields
        .notes
        .iter()
        .filter(|(id, _)| ctx.doc.parts.get(id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::Endnote))
        .map(|(id, n)| (n.order, *id, n.section))
        .collect();
    ids.sort();
    ids.into_iter().map(|(_, id, sect)| (id, sect)).collect()
}

/// Vertical sections are laid out on their pages turned on their side (see `vertical`).
fn turned_sections(ctx: &mut Ctx, sections: &[(usize, &SectionProps)], web: bool) -> Vec<Option<SectionProps>> {
    sections
        .iter()
        .map(|(_, s)| {
            (!web && s.text_direction.is_turned()).then(|| {
                ctx.fields.page_format = s.page_num_format;
                let top = body_top_for(ctx, s, s.headers.default);
                vertical::unturned_sect(s, top)
            })
        })
        .collect()
}

/// Where section `si`'s pages start and end. Headers and footers left out are linked to the
/// previous section's, and take its room. `fixed`: the margins are the room (continuous views and
/// turned sections).
fn section_tops(ctx: &mut Ctx, hf: &HfLinks, (si, sect): (usize, &SectionProps), fixed: bool) -> Tops {
    ctx.fields.page_format = sect.page_num_format;
    let (heads, feet) = (hf.heads.set(si), hf.feet.set(si));
    let hb = |i: Option<u32>| hf.defining_width(false, si, i);
    let fb = |i: Option<u32>| hf.defining_width(true, si, i);
    let body = if fixed { sect.margin_top.abs() } else { with_pct_base(ctx, hb(heads.default), |c| body_top_for(c, sect, heads.default)) };
    let first = if fixed || !sect.title_page { body } else { with_pct_base(ctx, hb(heads.first), |c| body_top_for(c, sect, heads.first)) };
    let foot = if fixed { f32::MAX } else { with_pct_base(ctx, fb(feet.default), |c| foot_top_for(c, sect, feet.default)) };
    let first_foot = if fixed || !sect.title_page { foot } else { with_pct_base(ctx, fb(feet.first), |c| foot_top_for(c, sect, feet.first)) };
    Tops { body, first, foot, first_foot }
}

/// Set up the walk state for a section before its header and footer room is measured: no grid yet
/// (the previous section's must not leak into headers, footers and separators), the field values
/// and the footnote separators.
fn begin_section_state(
    ctx: &mut Ctx,
    pb: &mut PageBuilder,
    (si, sect, page_format): (usize, &SectionProps, wordcraft_doc::section::NumFormat),
    totals: &Totals,
    web: bool,
) {
    let doc = ctx.doc;
    ctx.grid = para::Grid::default();
    pb.sect = Arc::new(SectionProps::clone(sect));
    pb.page_format = page_format;
    ctx.fields.page_format = page_format;
    pb.sect_idx = si;
    pb.sect_beneath = doc.note_options(sect, false).pos == wordcraft_doc::section::NotePos::BeneathText;
    if !web && !doc.footnote_separators.is_empty() {
        pb.seps = NoteSeps::new(ctx, &doc.footnote_separators, sect.text_width());
    }
    ctx.fields.section = u32::try_from(si).unwrap_or(u32::MAX).saturating_add(1);
    ctx.fields.section_pages = totals.section(si);
}

/// The section's own grid and line numbering, once its header and footer room is known.
fn apply_section_grid(ctx: &mut Ctx, pb: &mut PageBuilder, sect: &SectionProps) {
    ctx.grid = para::Grid::of(ctx.doc, sect);
    if sect.line_numbers.as_ref().is_some_and(|l| l.restart == wordcraft_doc::section::LineNumberRestart::Section) {
        pb.line_no = 0;
    }
}

/// The blank page that puts a section on the right side ends the previous section. It is
/// finished here, with the footnotes continued onto it, under that section's margins and
/// footnote separators: the page is the previous section's, and the new section's state is
/// already in place for the page that follows (#5620, as #5291 for the page before the break).
fn end_previous_section<'p>(ctx: &mut Ctx, pb: &mut PageBuilder, hf: &HfLinks<'p>, si: usize, block: usize, totals: &Totals) {
    let Some((_, prev)) = si.checked_sub(1).and_then(|k| hf.sections.get(k)) else { return };
    pb.sect = Arc::new(SectionProps::clone(prev));
    pb.page_format = prev.page_num_format;
    ctx.fields.page_format = prev.page_num_format;
    pb.sect_idx = si - 1;
    let (ph, pf) = (hf.heads.set(si - 1), hf.feet.set(si - 1));
    let top = body_top_for(ctx, prev, ph.default);
    pb.foot_top = foot_top_for(ctx, prev, pf.default);
    // `begin_section_state` has laid the separators out for the new section's text width.
    let doc = ctx.doc;
    let seps = if doc.footnote_separators.is_empty() {
        None
    } else {
        // The temporary separators are the ending section's, so any SECTION or
        // SECTIONPAGES field in them counts that section — not the following one,
        // whose field context `begin_section_state` has already installed.
        let saved = (ctx.fields.section, ctx.fields.section_pages);
        ctx.fields.section = u32::try_from(si - 1).unwrap_or(u32::MAX).saturating_add(1);
        ctx.fields.section_pages = totals.section(si - 1);
        let built = NoteSeps::new(ctx, &doc.footnote_separators, prev.text_width());
        ctx.fields.section = saved.0;
        ctx.fields.section_pages = saved.1;
        Some(std::mem::replace(&mut pb.seps, built))
    };
    // The filler is the previous section's page for footnote placement too: a note
    // continued onto it sits where that section puts its footnotes, not where the new
    // section (whose state is already in place) puts its own.
    let beneath = std::mem::replace(&mut pb.sect_beneath, doc.note_options(prev, false).pos == wordcraft_doc::section::NotePos::BeneathText);
    pb.new_page(block, top);
    pb.finish_page();
    pb.sect_beneath = beneath;
    if let Some(seps) = seps {
        pb.seps = seps;
    }
}

/// Start the section on a new page, after the blank one that puts it on the right side if any.
fn start_section_page<'p>(ctx: &mut Ctx, pb: &mut PageBuilder, hf: &HfLinks<'p>, sec: &Sec<'p>, (mode, block): (Mode, usize), totals: &Totals) {
    // A page holds text running one way: a section turning the other way starts a page.
    if !mode.web {
        pb.take_back_break_page();
    }
    let s = &ctx.doc.settings;
    let (filler, restart) = section_side(sec.start, sec.sect.page_num_start, pb.number, pb.pages.len(), s.even_odd_headers, s.mirror_margins);
    if filler && !mode.web {
        end_previous_section(ctx, pb, hf, sec.si, block, totals);
        pb.sect = Arc::new(SectionProps::clone(sec.sect));
        pb.page_format = sec.page_format;
        ctx.fields.page_format = sec.page_format;
        pb.sect_idx = sec.si;
    }
    if restart.is_some() {
        pb.restart_at = restart;
    }
    pb.foot_top = sec.tops.first_foot;
    pb.new_page(block, sec.tops.first);
}

/// Continuous: new column layout below the current text (its tallest column).
/// `noted`: the section before ended with its endnotes, so its last paragraph isn't right above.
fn continue_page(pb: &mut PageBuilder, sect: &SectionProps, (block, noted): (usize, bool)) {
    // Its objects are placed with its own section frame from here down.
    let frame = (pb.sect_idx, Arc::new(sect.clone()));
    if let Some(page) = pb.pages.last_mut() {
        page.sect_frames.push(frame);
    }
    pb.close_column_lines();
    pb.cols = sect.column_boxes();
    pb.col = 0;
    // Its lines' bottom, without its space after: a space after reaching a taller column's bottom
    // doesn't put it there.
    pb.prev_at_top = !noted && pb.y - pb.prev.as_ref().map_or(0.0, |p| p.2.max(0.0)) + 0.01 >= pb.max_y;
    pb.top = pb.text_bottom();
    pb.y = pb.top;
    pb.max_y = pb.top;
    pb.open_column_lines(block);
}

/// Whether the section's last page balances its columns (see [`balance_columns`]), and set what
/// the builder needs to know about the sections after it. Newspaper columns are balanced when the
/// next section starts on the same page (a continuous break), as in Word. That page is laid out
/// again from the start of the block that reaches it, with shorter columns.
fn prepare_section_end(pb: &mut PageBuilder, sections: &[(usize, &SectionProps)], (si, web): (usize, bool)) -> bool {
    let next = sections.get(si + 1).map(|(_, s)| s.start);
    // An ODF section may ask for balanced columns at the end of the document too, or for none.
    let follows = match pb.sect.balance_columns {
        None => next == Some(SectionStart::Continuous),
        Some(true) => next.is_none() || next == Some(SectionStart::Continuous),
        Some(false) => false,
    };
    let balance = !web && pb.cols.len() > 1 && pb.sect.valign == wordcraft_doc::section::PageVAlign::Top && follows;
    pb.col_break_page = None;
    pb.next_starts_page = !web && next.is_some_and(|s| s != SectionStart::Continuous);
    balance
}

fn place_block(ctx: &mut Ctx, pb: &mut PageBuilder, outline: &Option<OutlinePass>, block: usize, body_top: f32) {
    let Some(b) = ctx.doc.body.get(block) else { return };
    match (&**b, outline) {
        (Block::Para(p), Some(o)) => place_outline_para(ctx, pb, p, block, o),
        (Block::Table(_), Some(o)) if o.hidden.get(block).copied().unwrap_or(false) => {}
        (Block::Para(p), None) => place_para(ctx, pb, p, block, body_top),
        (Block::Table(t), _) => place_table(ctx, pb, t, block, body_top),
    }
    after_block(ctx, block);
}

/// After body block `block` is placed: where it ends a section, the lists that start over after
/// a section break do (#7382). Every pass that places blocks in order calls it.
fn after_block(ctx: &mut Ctx, block: usize) {
    if let Some(Block::Para(p)) = ctx.doc.body.get(block).map(|b| &**b)
        && p.section.is_some()
    {
        ctx.counters.section_break(&ctx.doc.numbering);
    }
}

/// Place the blocks from `block` to `last`, balancing the columns of the last page if asked.
/// Returns the block after them and the text boxes laid out in the balancing attempts thrown away.
fn place_section_blocks(
    ctx: &mut Ctx,
    pb: &mut PageBuilder,
    outline: &Option<OutlinePass>,
    (mut block, last): (usize, usize),
    (balance, body_top): (bool, f32),
    (run, si): (&mut Run, usize),
) -> (usize, usize) {
    if balance {
        run.turn_off();
    }
    block = run.enter(ctx, pb, si, block);
    let mut from = balance.then(|| (block, Snap::take(pb, ctx)));
    while block <= last && ctx.doc.body.get(block).is_some() {
        if run.at(ctx, pb, block, si) {
            return (ctx.doc.body.len(), 0);
        }
        let before = balance.then(|| (pb.pages.len(), Snap::take(pb, ctx)));
        pb.mark_block();
        place_block(ctx, pb, outline, block, body_top);
        if let Some((pages, snap)) = before
            && pb.pages.len() != pages
        {
            from = Some((block, snap));
        }
        block += 1;
    }
    let discarded = from.map_or(0, |(first, snap)| balance_columns(ctx, pb, (first, block), &snap, body_top));
    (block, discarded)
}

/// Endnotes at the end of the section: those referenced so far. Whether there were any.
fn section_endnotes(
    ctx: &mut Ctx,
    pb: &mut PageBuilder,
    endnotes: &mut VecDeque<(u32, usize)>,
    (sect, si, block): (&SectionProps, usize, usize),
) -> bool {
    if ctx.doc.note_options(sect, true).pos != wordcraft_doc::section::NotePos::SectEnd || pb.pages.is_empty() {
        return false;
    }
    let mut here = Vec::new();
    while let Some((id, _)) = endnotes.front().filter(|(_, s)| *s <= si).copied() {
        endnotes.pop_front();
        here.push(id);
    }
    let noted = !here.is_empty();
    place_endnotes(ctx, pb, here, block.saturating_sub(1));
    noted
}

/// Finish the pages: vertical alignment, the footnotes still continuing after the last page
/// (each page takes at least a line of the first note, so this ends; the cap is a backstop), and
/// the turned pages of vertical sections.
fn finish_pages(pb: PageBuilder, doc: &Document, sections: &[(usize, &SectionProps)], web: bool) -> Vec<Page> {
    let mut pb = pb;
    // Each page is aligned once, before its notes go on it: `finish_page` leaves the page
    // top-aligned after, so a page of continued notes isn't moved down again past the bottom
    // margin when the next one starts.
    pb.finish_page();
    let last_block = doc.body.len().saturating_sub(1);
    for _ in 0..MAX_NOTE_PAGES {
        if pb.carry.is_empty() {
            break;
        }
        let top = pb.top;
        pb.new_page(last_block, top);
        pb.finish_page();
    }
    pb.carry.clear();
    pb.raise_front();
    let mut pages = pb.pages;
    for p in &mut pages {
        boxes::join_shading(&mut p.items, &mut p.reading);
    }
    if !web {
        for p in &mut pages {
            if let Some((_, s)) = sections.get(p.section) {
                vertical::turn_page(p, s.text_direction, s);
            }
        }
    }
    pages
}

/// The web page is one long page as high as its text.
fn fit_web_page(pages: &mut [Page]) {
    let Some(p) = pages.first_mut() else { return };
    let bottom = p
        .items
        .iter()
        .filter_map(|it| if let Placed::Lines { y, para, l0, l1, .. } = it { item_bottom(*y, para, *l0, *l1) } else { None })
        .fold(0.0f32, f32::max);
    p.h = bottom + 36.0;
}

/// The floats found above their anchors, if they aren't all in the `early` floats' wrap areas.
fn uncovered_floats(ctx: &mut Ctx, early: &EarlyFloats) -> Option<EarlyFloats> {
    let mut above: Vec<((usize, usize), usize, WrapArea)> =
        ctx.floats_above.drain().filter_map(|(k, v)| v.map(|(page, area)| (k, page, area))).collect();
    above.sort_by_key(|(k, ..)| *k);
    let mut found = EarlyFloats::new();
    for ((block, oi), page, area) in above {
        found.entry(page).or_default().push((block, oi, area));
    }
    (!early_covered(&found, early)).then_some(found)
}

/// Fill in what depends on the finished pagination: page totals and page references in headers
/// and footers (they don't make the body lay out again), mirrored margins. The totals found if the
/// body must be laid out again for them.
fn fill_headers_footers(
    ctx: &mut Ctx,
    pages: &mut [Page],
    sections: &[(usize, &SectionProps)],
    (totals, may_repeat): (&Totals, bool),
) -> Option<Totals> {
    let found = Totals::of(pages, sections);
    if ctx.uses_totals && may_repeat && found != *totals {
        return Some(found);
    }
    ctx.track_totals = false;
    if headers_footers_refer_to_pages(ctx.doc) {
        let marks = bookmark_pages(ctx.doc, pages, sections);
        ctx.fields.bookmarks_key = marks_key(Some(&marks));
        ctx.fields.bookmark_pages = Arc::new(marks);
        // The pages are known now: output shows a reference to a missing bookmark as Word does.
        ctx.fields.output = ctx.opts.output_page_refs;
    }
    headers_footers(ctx, pages, sections, &found);
    if ctx.doc.settings.mirror_margins {
        mirror_even_pages(pages, sections);
    }
    None
}

/// Evict paragraph layouts that weren't used this pass if the cache accumulated too many stale entries.
fn evict_unused(cache: &mut LayoutCache) {
    if cache.paras.len() + cache.measures.len() > cache.used.len() + cache.used.len().clamp(512, 1024) {
        let used = std::mem::take(&mut cache.used);
        cache.paras.retain(|k, _| used.contains(k));
        cache.measures.retain(|k, _| used.contains(k));
        if cache.paras.capacity() > cache.paras.len().max(512) * 4 {
            cache.paras.shrink_to(cache.paras.len() * 2);
        }
        if cache.measures.capacity() > cache.measures.len().max(256) * 4 {
            cache.measures.shrink_to(cache.measures.len() * 2);
        }
        cache.used = used;
    }
}

fn index_lines(pages: &[Page]) -> HashMap<(StoryRef, Path), Vec<(usize, usize)>> {
    let mut index: HashMap<(StoryRef, Path), Vec<(usize, usize)>> = HashMap::new();
    for (pi, p) in pages.iter().enumerate() {
        for (ii, it) in p.items.iter().enumerate() {
            if let Placed::Lines { story, path, .. } = it {
                index.entry((*story, path.clone())).or_default().push((pi, ii));
            }
        }
    }
    index
}

/// Locations that can change the width of text or the size of a linked box on the next pass.
#[derive(Default)]
pub(crate) struct PassPages {
    pub notes: HashMap<u32, usize>,
    pub marks: Option<Arc<BookmarkPages>>,
    pub chains: Arc<textbox::ChainPages>,
    pub cells: Arc<super::table_flow::CellPages>,
}

/// One layout pass, numbering footnotes restarted on each page by `found.notes` ([`note_info`]),
/// with `totals` assumed for the page totals in the body, `found.marks` for the pages its `PAGEREF`s
/// show and `found.chains` for share-sized linked boxes on the pages that drew them
/// ([`textbox::chain_pages`]). With `may_repeat`, a pass whose body shows totals that turn out different asks to be
/// done again. Pages start with the wrap areas of the `early` floats; with `may_rewrap`, a pass
/// that finds others asks to be done again.
#[cfg(test)]
pub(crate) fn layout_pass(
    doc: &Document,
    cache: &mut LayoutCache,
    opts: &LayoutOptions,
    found: &PassPages,
    totals: &Totals,
    may_repeat: bool,
    (early, may_rewrap): (&EarlyFloats, bool),
) -> Pass {
    let mut run = Run::new(None);
    run.turn_off();
    layout_pass_with(doc, cache, opts, found, (totals, may_repeat), (early, may_rewrap), run)
}

/// [`layout_pass`], resuming the last layout as `run` plans ([`crate::resume`]).
pub(crate) fn layout_pass_with(
    doc: &Document,
    cache: &mut LayoutCache,
    opts: &LayoutOptions,
    found: &PassPages,
    (totals, may_repeat): (&Totals, bool),
    (early, may_rewrap): (&EarlyFloats, bool),
    mut run: Run,
) -> Pass {
    reset_cache(doc, cache, opts);
    let mut ctx = new_ctx(doc, cache, opts, (&found.notes, found.marks.as_ref(), totals));
    ctx.cell_pages = Arc::clone(&found.cells);
    ctx.chains = textbox::Chains::with_pages(Arc::clone(&found.chains));
    let hf = Arc::clone(&ctx.hf);
    let sections = &hf.sections;
    let mode = Mode::of(opts.view);
    ctx.mirror = doc.settings.mirror_margins && !mode.reflow;
    (ctx.stacked_marks, ctx.quiet_marks) = section_marks(doc, opts, sections);
    let outline = (opts.view == ViewMode::Outline).then(|| OutlinePass::new(doc, opts.outline.clone().unwrap_or_default()));
    let default_sect = SectionProps::default();
    let first_sect = sections.first().map_or(&default_sect, |(_, s)| *s);
    let web_sect = mode.reflow.then(|| reflow_sect(first_sect, opts));
    let sect_ref = web_sect.as_ref().unwrap_or(first_sect);
    let mut pb = new_page_builder(sect_ref, first_sect.page_num_format, early, mode.web, !may_rewrap && !mode.reflow);
    let mut endnotes = endnote_queue(&ctx);
    if !endnotes.is_empty()
        || !early.is_empty()
        || outline.is_some()
        || (opts.comment_balloons && !mode.web)
        || !found.notes.is_empty()
        || found.marks.is_some()
        || !found.cells.is_empty()
        || *found.chains != textbox::ChainPages::default()
    {
        run.turn_off();
    }
    // Text boxes laid out in balancing attempts that were thrown away.
    let mut boxes_discarded = 0usize;
    let mut block = 0usize;
    let turned = turned_sections(&mut ctx, sections, mode.web);
    let mut prev_turn = TextDirection::Horizontal;
    // The section before ended with its endnotes, below its last paragraph.
    let mut noted = false;
    let mut last_si = 0;
    for (si, (end, sect)) in sections.iter().enumerate() {
        if run.skips(si) {
            block = (*end).min(doc.body.len().saturating_sub(1)) + 1;
            continue;
        }
        last_si = si;
        if turned.get(si).is_some_and(Option::is_some) || sect.valign != wordcraft_doc::section::PageVAlign::Top {
            run.turn_off();
        }
        let page_format = sect.page_num_format;
        let turn = if mode.reflow { TextDirection::Horizontal } else { sect.text_direction };
        let sect: &SectionProps = match turned.get(si) {
            Some(Some(t)) => t,
            _ if mode.reflow => sect_ref,
            _ => sect,
        };
        let start = if si == 0 { SectionStart::NextPage } else { sect.start };
        if !mode.web && !pb.pages.is_empty() && (start != SectionStart::Continuous || turn != prev_turn) {
            // The page the section before ends on is finished with its own margins and footnote
            // separators, before this section's replace them: the footnotes pending on it
            // belong to the section whose page it is (#5289).
            pb.finish_page();
        }
        // This section's fields and separators, without the previous section's grid, before its
        // header and footer room is measured; its own grid once that room is known (#4501).
        begin_section_state(&mut ctx, &mut pb, (si, sect, page_format), totals, mode.web);
        let tops = section_tops(&mut ctx, &hf, (si, sect), mode.reflow || turn.is_turned());
        // Measuring the room took the (reflow) section's own number format; the body keeps the
        // document section's.
        ctx.fields.page_format = page_format;
        apply_section_grid(&mut ctx, &mut pb, sect);
        let sec = Sec { si, sect, page_format, start, tops };
        if mode.web && si > 0 {
            // one long page
        } else if pb.pages.is_empty() || start != SectionStart::Continuous || turn != prev_turn {
            if pb.after_break_mark {
                // The empty page after the break may be taken back ([`PageBuilder::take_back_break_page`]).
                run.forget_page(pb.pages.len());
            }
            start_section_page(&mut ctx, &mut pb, &hf, &sec, (mode, block), totals);
        } else {
            continue_page(&mut pb, sect, (block, noted));
        }
        prev_turn = turn;
        pb.foot_top = sec.tops.foot;
        let last = (*end).min(doc.body.len().saturating_sub(1));
        let balance = prepare_section_end(&mut pb, sections, (si, mode.web));
        if pb.cols.len() > 1 {
            run.turn_off();
        }
        let (next, discarded) = place_section_blocks(&mut ctx, &mut pb, &outline, (block, last), (balance, sec.tops.body), (&mut run, si));
        (block, boxes_discarded) = (next, boxes_discarded + discarded);
        if run.met {
            break;
        }
        noted = section_endnotes(&mut ctx, &mut pb, &mut endnotes, (sect, si, block));
    }
    if !run.met {
        if pb.pages.is_empty() {
            pb.new_page(0, sect_ref.margin_top.abs());
        }
        // The rest of the endnotes after the last paragraph.
        let rest: Vec<u32> = endnotes.into_iter().map(|(id, _)| id).collect();
        place_endnotes(&mut ctx, &mut pb, rest, block);
    }
    let resumed = run.resumed();
    ctx.cache.pending = if opts.incremental { run.finish(doc, opts, &mut pb, &ctx, last_si) } else { None };
    let mut pages = finish_pages(pb, doc, sections, mode.web);
    if mode.web {
        fit_web_page(&mut pages);
    }
    ctx.grid = para::Grid::default();
    if !mode.reflow
        && may_rewrap
        && let Some(found) = uncovered_floats(&mut ctx, early)
    {
        return Pass::Rewrap(found);
    }
    if !mode.reflow
        && let Some(found) = fill_headers_footers(&mut ctx, &mut pages, sections, (totals, may_repeat))
    {
        return Pass::Again(found);
    }
    for p in &mut pages {
        boxes::join_shading(&mut p.header, &mut Vec::new());
        boxes::join_shading(&mut p.footer, &mut Vec::new());
    }
    if !resumed {
        evict_unused(ctx.cache);
    }
    let mut lay = DocLayout { index: index_lines(&pages), pages, ms: 0.0, text_boxes: 0 };
    if opts.comment_balloons && !mode.web {
        balloons::add(&mut ctx, &mut lay);
    }
    lay.text_boxes = ctx.boxes.total().saturating_sub(boxes_discarded);
    Pass::Done(lay)
}

/// Pagination state saved before a block, to lay the blocks from there out again (balancing
/// columns): the builder without its pages, how far its last page had got, and the walk state.
pub(crate) struct Snap {
    pub(crate) pb: PageBuilder,
    pub(crate) pages: usize,
    pub(crate) items: usize,
    pub(crate) behind: usize,
    pub(crate) counters: Counters,
    pub(crate) eq_count: u32,
    page_field: u32,
    pub(crate) boxes: usize,
    pub(crate) header_repeats: usize,
}

impl Snap {
    pub(crate) fn take(pb: &mut PageBuilder, ctx: &Ctx) -> Self {
        // The pages stay out of the copy: it would cost the whole document per block.
        let (pages, behind, front) = (std::mem::take(&mut pb.pages), std::mem::take(&mut pb.behind), std::mem::take(&mut pb.front));
        let copy = pb.clone();
        (pb.pages, pb.behind, pb.front) = (pages, behind, front);
        Snap {
            pb: copy,
            pages: pb.pages.len(),
            items: pb.pages.last().map_or(0, |p| p.items.len()),
            behind: pb.behind.last().copied().unwrap_or(0),
            counters: ctx.counters.clone(),
            eq_count: ctx.eq_count,
            page_field: ctx.fields.page,
            boxes: ctx.boxes.total(),
            header_repeats: ctx.header_repeats,
        }
    }

    /// Go back to this state: drop the pages added since and what was added to the last one
    /// (appended, or inserted at the front behind the text).
    fn restore(&self, pb: &mut PageBuilder, ctx: &mut Ctx) {
        let (mut pages, mut behind, mut front) = (std::mem::take(&mut pb.pages), std::mem::take(&mut pb.behind), std::mem::take(&mut pb.front));
        pages.truncate(self.pages);
        behind.truncate(self.pages);
        front.truncate(self.pages);
        // The objects in front of the text that were added to the last page since go with them.
        let kept = self.items.saturating_sub(self.behind);
        if let Some(f) = front.last_mut() {
            f.retain(|r| r.end <= kept);
        }
        if let Some(pg) = pages.last_mut() {
            let k = behind.last().copied().unwrap_or(0).saturating_sub(self.behind).min(pg.items.len());
            pg.items.drain(..k);
            pg.items.truncate(self.items);
        }
        if let Some(b) = behind.last_mut() {
            *b = self.behind;
        }
        *pb = self.pb.clone();
        (pb.pages, pb.behind, pb.front) = (pages, behind, front);
        ctx.counters = self.counters.clone();
        ctx.eq_count = self.eq_count;
        ctx.fields.page = self.page_field;
        ctx.header_repeats = self.header_repeats;
    }
}

/// One balancing pass: blocks `first..end` laid out again from `snap` with the columns on `page`
/// ending `h` below `top`; true if the page's text fits them.
fn balance_pass(
    ctx: &mut Ctx,
    pb: &mut PageBuilder,
    snap: &Snap,
    (first, end): (usize, usize),
    (page, top, h): (usize, f32, f32),
    body_top: f32,
) -> bool {
    let relaxed = pb.relaxed;
    snap.restore(pb, ctx);
    pb.relaxed = relaxed;
    pb.balance = Some((page, h));
    pb.cap_columns();
    for block in first..end {
        match ctx.doc.body.get(block).map(|b| &**b) {
            Some(Block::Para(p)) => place_para(ctx, pb, p, block, body_top),
            Some(Block::Table(t)) => place_table(ctx, pb, t, block, body_top),
            None => break,
        }
        after_block(ctx, block);
        // Spilled onto another page: too short (and no need to lay out the rest).
        if pb.pages.len() > page + 1 {
            break;
        }
    }
    pb.balance = None;
    pb.cap_columns();
    pb.pages.len() == page + 1 && pb.content_bottom <= top + h + 0.5
}

/// Balancing lays out at most this many pages again per pass (a block reaching the last page
/// from further back is left unbalanced), so its cost stays a small multiple of one page.
const BALANCE_MAX_PAGES: usize = 16;

/// Passes of the binary search on the column height (enough for well under a point).
const BALANCE_PASSES: usize = 12;

/// Balance the columns on the last page of a section followed by a continuous break, as Word
/// does: lay blocks `first..end` out again from `snap` (taken before `first`) with the shortest
/// columns that still hold that page's text — a binary search on the column height, where a
/// height fits when nothing moves to another page and nothing (an unsplittable row, a line
/// taller than the column) runs past it. Keep-together, keep-with-next and widow/orphan control
/// apply as usual, so the columns may come out a little uneven. Not balanced: a page with an
/// explicit column break, which says where the columns end. Returns the text boxes laid out in the
/// passes thrown away.
fn balance_columns(ctx: &mut Ctx, pb: &mut PageBuilder, blocks: (usize, usize), snap: &Snap, body_top: f32) -> usize {
    let page = pb.pages.len().saturating_sub(1);
    let ncols = pb.cols.len().max(1) as f32;
    let top = pb.top;
    let full = pb.uncapped_bottom() - top;
    let used = pb.content_bottom.min(pb.uncapped_bottom()) - top;
    if pb.col_break_page == Some(page)
        || snap.pages == 0
        || (page + 1).saturating_sub(snap.pages) > BALANCE_MAX_PAGES
        || used <= 1.0
        || full <= 1.0
        || pb.cols.len() < 2
    {
        return 0;
    }
    let pass = |ctx: &mut Ctx, pb: &mut PageBuilder, h: f32| balance_pass(ctx, pb, snap, blocks, (page, top, h), body_top);
    // The text on the page fills `ncols` columns at least `used / ncols` high; the original layout
    // (`full`) fits, and so, nearly always, do columns as high as its tallest one.
    let mut lo = (used / ncols - 1.0).max(0.0);
    let mut hi = full;
    let mut last = None;
    let discard = |ctx: &Ctx| ctx.boxes.total().saturating_sub(snap.boxes);
    let mut thrown = discard(ctx);
    if used < full - 0.5 {
        let ok = pass(ctx, pb, used);
        if ok {
            hi = used;
        }
        last = Some((used, ok));
    }
    for _ in 0..BALANCE_PASSES {
        if hi - lo <= 1.0 {
            break;
        }
        let mid = (lo + hi) / 2.0;
        thrown = discard(ctx);
        let ok = pass(ctx, pb, mid);
        if ok {
            hi = mid;
        } else {
            lo = mid;
        }
        last = Some((mid, ok));
    }
    // End on the best height (the full column, as laid out first, when none was shorter).
    let mut fits = true;
    if last != Some((hi, true)) {
        thrown = discard(ctx);
        fits = pass(ctx, pb, hi);
        if !fits && hi < full {
            thrown = discard(ctx);
            fits = pass(ctx, pb, full);
        }
    }
    // From Word 2013's layout the strict widow/orphan and keep rules (`Flow::strict_widow_control`)
    // can push text past even the full column (on a page whose columns are only a couple of lines
    // high, where moving a line on to the next column never helps). The layout first made, without
    // them, always fit it, so lay the page out as it was then rather than leave the pass that
    // spilled to a new page.
    if !fits {
        thrown = discard(ctx);
        pb.relaxed = true;
        pass(ctx, pb, full);
        pb.relaxed = false;
    }
    thrown
}

/// Milliseconds since an arbitrary epoch (monotonic on native; the browser's clock on the web).
pub fn now_ms() -> f64 {
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    {
        static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * 1000.0
    }
    // `Instant::now()` panics on wasm32-unknown-unknown, so ask the browser's clock.
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        let ms = js_sys::Date::now();
        if ms.is_finite() { ms } else { 0.0 }
    }
}
