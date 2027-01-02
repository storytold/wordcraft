use super::boxes::{BoxInput, layout_box};
use super::cache::{Totals, hash_of};
use super::ctx::{Ctx, with_pct_base, with_pin};
use super::flow::again;
use super::page::{PageBuilder, PageFrame, page_border_rules};
use super::placed::{HfSlot, Placed};
use super::{
    Arc, Document, HashMap, HashSet, HeaderSet, InlineObject, Page, Path, Rect, SectionProps, SectionStart, StoryRef, ViewMode, fields, styleref,
    work,
};

/// Whether a section that starts on a new page needs a blank page first so it lands on the right
/// side, and the page number it restarts at. `last` is the number of the page before it and
/// `pages` how many pages there are so far.
/// - An odd- or even-page break counts on from the previous section's numbers. A section that
///   restarts its numbering gets no blank page unless the document prints both sides (different
///   odd and even headers, or mirror margins); a restart at the wrong parity takes the next number.
/// - With different odd and even headers, a next-page restart needs a blank page only if its
///   number has the same parity as the preceding page's number.
///
/// (Word's output for docxide-pdf's fixtures: bush_fires_act_comparison has a blank page 2.)
pub(crate) fn section_side(start: SectionStart, restart: Option<u32>, last: u32, pages: usize, even_odd: bool, mirror: bool) -> (bool, Option<u32>) {
    match start {
        SectionStart::OddPage | SectionStart::EvenPage => {
            let want_odd = start == SectionStart::OddPage;
            let continuing_odd = last.saturating_add(1) % 2 == 1;
            let filler = pages > 0 && continuing_odd != want_odd && (restart.is_none() || even_odd || mirror);
            let restart = restart.map(|n| if (n % 2 == 1) == want_odd { n } else { n.saturating_add(1) });
            (filler, restart)
        }
        SectionStart::NextPage => {
            let filler = even_odd && pages > 0 && restart.is_some_and(|n| n.is_multiple_of(2) == last.is_multiple_of(2));
            (filler, restart)
        }
        SectionStart::Continuous | SectionStart::NextColumn => (false, restart),
    }
}

/// Whether `page` (after `prev`) is its section's first page, the one a different first page's
/// header and footer go on: the page where the section begins. A page's section is the one at its
/// top, so a section that starts continuously part-way down `prev` has no first page of its own:
/// Word shows the earlier section's header there and the section's default one from the next page
/// on; the case where its first paragraph begins on `prev` and runs over is treated the same way
/// (inferred, not measured separately in Word). `sections` as [`Document::sections`] gives them
/// (each with its last block).
pub(crate) fn begins_section(sections: &[(usize, &SectionProps)], prev: Option<&Page>, page: &Page) -> bool {
    if prev.is_some_and(|p| p.section == page.section) {
        return false;
    }
    let start = page.section.checked_sub(1).and_then(|k| sections.get(k)).map_or(0, |(end, _)| end.saturating_add(1));
    // A first paragraph (or table) that begins part-way down `prev` and runs over still began
    // the section there.
    let began_before = prev.is_some_and(|p| {
        p.items
            .iter()
            .any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if path.0.first().is_some_and(|&b| b as usize >= start)))
    });
    start >= page.first_block && !began_before
}

/// The document's sections with their headers and footers (Word's "link to previous"), each
/// section's resolved once for the whole layout in document order rather than by looking back
/// over the sections before it whenever one is needed.
pub(crate) struct HfLinks<'a> {
    pub(crate) sections: Vec<(usize, &'a SectionProps)>,
    pub(crate) heads: Linked,
    pub(crate) feet: Linked,
}

impl<'a> HfLinks<'a> {
    pub(crate) fn new(sections: Vec<(usize, &'a SectionProps)>) -> Self {
        let heads = Linked::new(&sections, |s| s.headers);
        let feet = Linked::new(&sections, |s| s.footers);
        HfLinks { sections, heads, feet }
    }

    /// The text width of the section that defines header (or, `footer`, footer) `id`, when
    /// section `si` inherits it rather than naming it (`None` when it names it). Measured in
    /// Word: an inherited part's percentage-width tables are sized by that section, though it's
    /// laid out on `si`'s pages.
    pub(crate) fn defining_width(&self, footer: bool, si: usize, id: Option<u32>) -> Option<f32> {
        let id = id?;
        work::steps(1);
        let linked = if footer { &self.feet } else { &self.heads };
        let own = self.sections.get(si)?.1;
        if linked.own.get(si).is_some_and(|h| [h.default, h.first, h.even].contains(&Some(id))) {
            return None;
        }
        // The last section before `si` naming it.
        let namers = linked.namers.get(&id)?;
        let k = *namers.get(namers.partition_point(|&k| k < si).checked_sub(1)?)?;
        self.sections.get(k).map(|(_, s)| s.text_width()).filter(|w| (w - own.text_width()).abs() > 0.01)
    }
}

/// The headers (or footers) of every section: those it names, and with those it leaves out
/// inherited from the sections before it.
pub(crate) struct Linked {
    own: Vec<HeaderSet>,
    linked: Vec<HeaderSet>,
    /// The sections naming each part, in order.
    namers: HashMap<u32, Vec<usize>>,
}

impl Linked {
    fn new(sections: &[(usize, &SectionProps)], get: fn(&SectionProps) -> HeaderSet) -> Self {
        let own: Vec<HeaderSet> = sections.iter().map(|(_, s)| get(s)).collect();
        let mut linked = Vec::with_capacity(own.len());
        let mut namers: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut prev = HeaderSet::default();
        for (si, o) in own.iter().enumerate() {
            work::steps(1);
            prev = HeaderSet { default: o.default.or(prev.default), first: o.first.or(prev.first), even: o.even.or(prev.even) };
            linked.push(prev);
            for id in [o.default, o.first, o.even].into_iter().flatten() {
                let v = namers.entry(id).or_default();
                if v.last() != Some(&si) {
                    v.push(si);
                }
            }
        }
        Linked { own, linked, namers }
    }

    /// Section `si`'s headers (or footers), those it leaves out inherited.
    pub(crate) fn set(&self, si: usize) -> HeaderSet {
        self.linked.get(si).copied().unwrap_or_default()
    }
}

/// Header rows are re-placed on every page a table spills onto, so a table is O(header items ×
/// pages) placed items — and an exact-height header row keeps all its overflowing text without
/// growing, so a few KB of document could otherwise fill memory. Once this many items (a row
/// counts at least one) have been repeated across the whole layout (every table together), later pages carry no header rows;
/// pagination still finishes. Far above any real table (three ordinary header rows over some
/// 5 000 pages).
pub(crate) const MAX_HEADER_ITEMS: usize = 500_000;

#[cfg(test)]
thread_local! {
    /// A smaller [`MAX_HEADER_ITEMS`] for tests, so a short table can reach it.
    pub(crate) static HEADER_ITEMS_CAP: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_HEADER_ITEMS) };
}

/// [`MAX_HEADER_ITEMS`], or the test cap ([`HEADER_ITEMS_CAP`]) in tests.
pub(crate) fn header_items_cap() -> usize {
    #[cfg(test)]
    return HEADER_ITEMS_CAP.with(|c| c.get());
    #[cfg(not(test))]
    MAX_HEADER_ITEMS
}

/// What re-placing `it` costs against [`MAX_HEADER_ITEMS`] (and laying it out against
/// [`textbox::MAX_FLOW_WORK`]): one, and for a clipped group (a floating Drawing Canvas) every
/// member below it, nested groups included, as placing clones them all. Counted with an explicit
/// stack, and counting stops once the total passes `limit` (the result is then just over it), so
/// neither deep nesting nor a huge group makes the count itself costly.
pub(crate) fn placed_cost(it: &Placed, limit: usize) -> usize {
    placed_cost_by(it, limit, |_| 1)
}

/// [`placed_cost`] with each item (the group itself and every member) costing `cost` of it.
pub(crate) fn placed_cost_by(it: &Placed, limit: usize, cost: impl Fn(&Placed) -> usize) -> usize {
    let mut count = 0usize;
    let mut stack: Vec<std::slice::Iter<Placed>> = Vec::new();
    let mut next = Some(it);
    loop {
        let cur = match next.take() {
            Some(c) => c,
            None => loop {
                match stack.last_mut() {
                    None => return count,
                    Some(iter) => match iter.next() {
                        Some(c) => break c,
                        None => {
                            stack.pop();
                        }
                    },
                }
            },
        };
        count = count.saturating_add(cost(cur));
        if count > limit {
            return count;
        }
        if let Placed::Clip { items, .. } = cur {
            stack.push(items.iter());
        }
    }
}

fn header_footer_slot(sect: &SectionProps, first: bool, even_odd: bool, page_number: u32) -> HfSlot {
    if sect.title_page && first {
        HfSlot::First
    } else if even_odd && page_number.is_multiple_of(2) {
        HfSlot::Even
    } else {
        HfSlot::Default
    }
}

fn part_for_slot(set: HeaderSet, slot: HfSlot) -> Option<u32> {
    match slot {
        HfSlot::First => set.first,
        HfSlot::Even => set.even.or(set.default),
        HfSlot::Default => set.default,
    }
}

/// `section_tops` measures the first or default part with the declared margins.
/// An even slot can use that same default part, including an explicit reference to it.
/// A turned section or an exact (negative) top margin uses a fixed body top.
fn measured_for_body(sect: &SectionProps, set: HeaderSet, slot: HfSlot, id: u32) -> bool {
    if sect.margin_top < 0.0 || sect.text_direction.is_turned() {
        return false;
    }
    let measured = if slot == HfSlot::First { set.first } else { set.default };
    measured == Some(id)
}

/// Lays a header out with `frame` and returns the layout to keep: if `measured` is true and the
/// header grows more than `0.01` past `body_top`, retries with the declared margins
/// (`margin_area: None`) and keeps that layout when it is more than `0.01` shorter, restoring list
/// counters and equation count for whichever layout is dropped. Both [`header_table_areas`] and
/// [`headers_footers`] use this so body table avoidance matches the header actually drawn.
fn lay_header_box<T>(
    ctx: &mut Ctx,
    frame: PageFrame<'_>,
    header_y: f32,
    body_top: f32,
    measured: bool,
    mut lay: impl FnMut(&mut Ctx, PageFrame<'_>) -> (f32, T),
) -> T {
    // List counters and equation numbers before the header, so a second layout counts from the
    // same place and only the layout kept advances them.
    let before = (ctx.counters.clone(), ctx.eq_count);
    let (laid_h, laid) = lay(ctx, frame);
    if measured && header_y + laid_h > body_top + 0.01 {
        let rendered = (std::mem::replace(&mut ctx.counters, before.0), ctx.eq_count);
        ctx.eq_count = before.1;
        let (measured_h, measured) = lay(ctx, PageFrame { margin_area: None, ..frame });
        if measured_h < laid_h - 0.01 {
            return measured;
        }
        (ctx.counters, ctx.eq_count) = rendered;
    }
    laid
}

/// Header tables can displace a non-overlapping body table. Page-positioned drawings keep
/// their own wrapping rules, so only table areas are retained from the header layout.
pub(crate) fn header_table_areas(ctx: &mut Ctx, pb: &PageBuilder) -> Vec<Rect> {
    if pb.web || ctx.opts.view == ViewMode::Read {
        return Vec::new();
    }
    let Some(page) = pb.pages.last() else { return Vec::new() };
    let hf = Arc::clone(&ctx.hf);
    let first = begins_section(&hf.sections, pb.pages.iter().rev().nth(1), page);
    let key = (page.section, page.number, first);
    if let Some(areas) = ctx.header_tables.get(&key) {
        return areas.clone();
    }
    let Some((_, sect)) = hf.sections.get(page.section) else { return Vec::new() };
    if sect.text_direction.is_turned() {
        return Vec::new();
    }
    let set = hf.heads.set(page.section);
    let slot = header_footer_slot(sect, first, ctx.doc.settings.even_odd_headers, page.number);
    let Some(id) = part_for_slot(set, slot) else { return Vec::new() };
    let Some(part) = ctx.doc.parts.get(&id) else { return Vec::new() };
    let blocks = part.blocks.clone();
    let header_measured = measured_for_body(sect, set, slot, id);
    let x = sect.margin_left + sect.gutter;
    let frame =
        PageFrame { sect, margin_area: Some((page.body.y, page.body.bottom())), origin: (x, sect.header), number: page.number, mirror: ctx.mirror };
    let base = hf.defining_width(false, page.section, Some(id));
    let counters = std::mem::take(&mut ctx.counters);
    let boxes = std::mem::take(&mut ctx.boxes);
    let chains = std::mem::take(&mut ctx.chains);
    let fields = ctx.fields.clone();
    let grid = std::mem::take(&mut ctx.grid);
    let track = std::mem::replace(&mut ctx.track_totals, false);
    ctx.fields.page_format = sect.page_num_format;
    ctx.fields.page = page.number;
    let mut areas = lay_header_box(ctx, frame, sect.header, page.body.y, header_measured, |ctx, frame| {
        let res = again(ctx, 0, |ctx| {
            with_pct_base(ctx, base, |ctx| layout_box(ctx, BoxInput::other(StoryRef::Part(id), &blocks, sect.text_width(), 0, Some(frame))))
        });
        (res.height, res.table_areas)
    });
    ctx.counters = counters;
    ctx.boxes = boxes;
    ctx.chains = chains;
    ctx.fields = fields;
    ctx.grid = grid;
    ctx.track_totals = track;
    for r in &mut areas {
        r.x += x;
        r.y += sect.header;
    }
    ctx.header_tables.insert(key, areas.clone());
    areas
}

/// Whether a header, a footer or a text box shows a `PAGEREF` field, which they resolve from the
/// paginated body (see [`bookmark_pages`]).
pub(crate) fn headers_footers_refer_to_pages(doc: &Document) -> bool {
    use wordcraft_doc::PartKind;
    doc.parts.iter().filter(|(_, part)| matches!(part.kind, PartKind::Header | PartKind::Footer | PartKind::TextBox)).any(|(id, _)| {
        let story = StoryRef::Part(*id);
        doc.para_paths(story)
            .iter()
            .filter_map(|path| doc.para(story, path))
            .any(|p| p.objects.iter().any(|o| matches!(o, InlineObject::Field { instr, .. } if fields::field_name(instr) == "PAGEREF")))
    })
}

/// Whether a story laid out with the body (the body itself, text boxes, footnotes and endnotes)
/// shows an unlocked `PAGEREF` field, which output resolves from the paginated document
/// ([`crate::LayoutOptions::output_page_refs`]); a locked one keeps its result, so it needs no
/// extra pass. Headers and footers are filled in after pagination and need none either.
pub(crate) fn flow_refers_to_pages(doc: &Document) -> bool {
    use wordcraft_doc::PartKind;
    let refers = |story: StoryRef| {
        doc.para_paths(story).iter().filter_map(|path| doc.para(story, path)).any(|p| {
            p.objects.iter().any(|o| matches!(o, InlineObject::Field { instr, locked, .. } if !*locked && fields::field_name(instr) == "PAGEREF"))
        })
    };
    refers(StoryRef::Body)
        || doc
            .parts
            .iter()
            .filter(|(_, part)| matches!(part.kind, PartKind::TextBox | PartKind::Footnote | PartKind::Endnote))
            .any(|(id, _)| refers(StoryRef::Part(*id)))
}

/// The names of all the document's bookmarks, in any story: a `PAGEREF` to one of them that
/// [`bookmark_pages`] can't place keeps its result rather than showing Word's error.
pub(crate) fn bookmark_names(doc: &Document) -> HashSet<String> {
    let mut names = HashSet::new();
    let stories = std::iter::once(StoryRef::Body).chain(doc.parts.keys().map(|id| StoryRef::Part(*id)));
    for story in stories {
        for path in doc.para_paths(story) {
            let Some(p) = doc.para(story, &path) else { continue };
            for o in &p.objects {
                if let InlineObject::BookmarkStart { name } = o {
                    names.insert(name.clone());
                }
            }
        }
    }
    names
}

/// Where each bookmark in the body, a footnote or an endnote, or in a text box anchored in one of
/// them, starts: the number and number format of the page it is placed on (with two of the same
/// name, the first found). A bookmark in a text box is on the page of the box's anchor (measured
/// in Word for Windows); one in a note, on the page that shows that part of the note.
pub(crate) fn bookmark_pages(doc: &Document, pages: &[Page], sections: &[(usize, &SectionProps)]) -> fields::BookmarkPages {
    use wordcraft_doc::PartKind;
    // Each paragraph's bookmarks: name, offset, and its line in the paragraph layout last looked
    // up (the pieces of a paragraph usually share one).
    let mut wanted: Wanted = HashMap::new();
    let mut seen = HashSet::new();
    let mut stories = vec![StoryRef::Body];
    let mut notes: Vec<u32> =
        doc.parts.iter().filter(|(_, part)| matches!(part.kind, PartKind::Footnote | PartKind::Endnote)).map(|(id, _)| *id).collect();
    notes.sort_unstable();
    stories.extend(notes.into_iter().map(StoryRef::Part));
    for &story in &stories {
        for path in doc.para_paths(story) {
            let Some(p) = doc.para(story, &path) else { continue };
            if !p.objects.iter().any(|o| matches!(o, InlineObject::BookmarkStart { .. })) {
                continue;
            }
            for (off, o) in p.object_offsets().into_iter().zip(&p.objects) {
                if let InlineObject::BookmarkStart { name } = o
                    && seen.insert(name.as_str())
                {
                    wanted.entry(story).or_default().entry(path.clone()).or_default().push((name.clone(), off, None));
                }
            }
        }
    }
    if doc.parts.values().any(|part| part.kind == PartKind::TextBox) {
        let mut boxes = HashSet::new();
        for &story in &stories {
            for path in doc.para_paths(story) {
                let Some(p) = doc.para(story, &path) else { continue };
                for (off, o) in p.object_offsets().into_iter().zip(&p.objects) {
                    for id in o.text_boxes() {
                        box_bookmarks(doc, id, (story, &path, off), &mut boxes, &mut wordcraft_doc::BoxBudget::default(), &mut seen, &mut wanted);
                    }
                }
            }
        }
    }
    let mut out = fields::BookmarkPages::new();
    for page in pages {
        if wanted.is_empty() {
            break;
        }
        let format = sections.get(page.section).map(|(_, s)| s.page_num_format).unwrap_or_default();
        for it in &page.items {
            let Placed::Lines { story, path, para, l0, l1, .. } = it else { continue };
            let Some(paras) = wanted.get_mut(story) else { continue };
            let Some(marks) = paras.get_mut(path) else { continue };
            let layout = Arc::as_ptr(para) as usize;
            marks.retain_mut(|(name, off, line)| {
                let li = match *line {
                    Some((k, li)) if k == layout => li,
                    _ => {
                        let li = para.line_of(*off);
                        *line = Some((layout, li));
                        li
                    }
                };
                if !(*l0..*l1).contains(&li) {
                    return true;
                }
                out.insert(std::mem::take(name), (page.number, format));
                false
            });
            if marks.is_empty() {
                paras.remove(path);
                if paras.is_empty() {
                    wanted.remove(story);
                }
            }
        }
    }
    out
}

/// The bookmarks [`bookmark_pages`] looks for, by story and paragraph: name, offset, and the line
/// in the paragraph layout last looked up.
type Wanted = HashMap<StoryRef, HashMap<Path, Vec<(String, usize, Option<(usize, usize)>)>>>;

/// Add the bookmarks of text box `id`, and of the boxes inside it, to `wanted` at `anchor` (the
/// story, paragraph and offset of the outermost box). A box shown twice, or inside itself, counts
/// once, and the boxes inside one go as deep as layout shows them ([`wordcraft_doc::BoxBudget`]): a
/// bookmark in a box nested deeper has no page.
fn box_bookmarks<'d>(
    doc: &'d Document,
    id: u32,
    anchor: (StoryRef, &Path, usize),
    boxes: &mut HashSet<u32>,
    budget: &mut wordcraft_doc::BoxBudget,
    seen: &mut HashSet<&'d str>,
    wanted: &mut Wanted,
) {
    if boxes.contains(&id) || !budget.enter(id) {
        return;
    }
    boxes.insert(id);
    let story = StoryRef::Part(id);
    for path in doc.para_paths(story) {
        let Some(p) = doc.para(story, &path) else { continue };
        for o in &p.objects {
            if let InlineObject::BookmarkStart { name } = o
                && seen.insert(name.as_str())
            {
                wanted.entry(anchor.0).or_default().entry(anchor.1.clone()).or_default().push((name.clone(), anchor.2, None));
            }
            for inner in o.text_boxes() {
                box_bookmarks(doc, inner, anchor, boxes, budget, seen, wanted);
            }
        }
    }
    budget.leave();
}

/// A key for caches standing for `marks`: 0 while the pages aren't known (`None`), something else
/// once they are, even with no bookmarks (output then shows missing ones as errors).
pub(crate) fn marks_key(marks: Option<&fields::BookmarkPages>) -> u64 {
    let Some(marks) = marks else { return 0 };
    let mut v: Vec<_> = marks.iter().collect();
    v.sort_by(|a, b| a.0.cmp(b.0));
    hash_of(&v).max(1)
}

/// Add the separator only to a numbered chapter.
fn prefix(sect: &SectionProps, number: Option<String>) -> String {
    use wordcraft_doc::section::ChapterSep;
    let Some(mut number) = number.filter(|s| !s.is_empty()) else { return String::new() };
    number.push(match sect.chapter_sep.unwrap_or(ChapterSep::Hyphen) {
        ChapterSep::Hyphen => '-',
        ChapterSep::Period => '.',
        ChapterSep::Colon => ':',
        ChapterSep::EmDash => '—',
        ChapterSep::EnDash => '–',
    });
    number
}

/// Per-pass chapter lookups shared by section measurement and the final pages.
#[derive(Default)]
pub(crate) struct Chapters {
    headings: HashMap<u8, Vec<usize>>,
    pub samples: Vec<String>,
}

impl Chapters {
    pub fn new(ctx: &mut Ctx, sections: &[(usize, &SectionProps)]) -> Self {
        let mut out = Self::default();
        if !sections.iter().any(|(_, s)| matches!(s.chapter_style, Some(1..=9))) {
            return out;
        }
        let ix = ctx.cache.style_index(ctx.doc);
        let mut first = 0;
        for &(last, sect) in sections {
            let sample = sect.chapter_style.and_then(|level| {
                let headings = out.headings.entry(level).or_insert_with(|| ix.chapter_headings(level, ctx));
                ix.chapter_sample(headings, first, last)
            });
            out.samples.push(prefix(sect, sample));
            first = last.saturating_add(1);
        }
        out
    }
}

pub(crate) fn headers_footers(ctx: &mut Ctx, pages: &mut [Page], sections: &[(usize, &SectionProps)], totals: &Totals, chapters: &Chapters) {
    let total = pages.len() as u32;
    let hf = Arc::clone(&ctx.hf);
    let even_odd = ctx.doc.settings.even_odd_headers;
    let styles = (!chapters.headings.is_empty() || styleref::headers_use_styleref(ctx.doc)).then(|| ctx.cache.style_index(ctx.doc));
    let first_of_section: HashSet<usize> = (0..pages.len())
        .filter(|&i| pages.get(i).is_some_and(|p| begins_section(sections, i.checked_sub(1).and_then(|k| pages.get(k)), p)))
        .collect();
    for (i, page) in pages.iter_mut().enumerate() {
        let Some((_, sect)) = sections.get(page.section) else { continue };
        // Inherit header/footer references from earlier sections (Word's "link to previous").
        page.hf_slot = header_footer_slot(sect, first_of_section.contains(&i), even_odd, page.number);
        let heads = hf.heads.set(page.section);
        let hid = part_for_slot(heads, page.hf_slot);
        let fid = part_for_slot(hf.feet.set(page.section), page.hf_slot);
        ctx.fields.page = page.number;
        ctx.fields.page_format = sect.page_num_format;
        ctx.fields.pages = total;
        ctx.fields.section_pages = totals.section(page.section);
        ctx.fields.section = page.section as u32 + 1;
        // STYLEREF: the body paragraphs on this page.
        ctx.fields.styleref = styles.as_ref().map(|ix| {
            let paths = page.items.iter().filter_map(|it| match it {
                Placed::Lines { story: StoryRef::Body, path, .. } => Some(path),
                _ => None,
            });
            (ix.clone(), ix.page_at(paths, page.first_block))
        });
        let chapter = sect.chapter_style.and_then(|level| {
            let (ix, at) = ctx.fields.styleref.as_ref()?;
            ix.page_chapter(chapters.headings.get(&level)?, *at)
        });
        ctx.fields.chapter_prefix = prefix(sect, chapter);
        let w = sect.text_width();
        let x = sect.margin_left + sect.gutter;
        if let Some(id) = hid
            && let Some(part) = ctx.doc.parts.get(&id)
        {
            let blocks = part.blocks.clone();
            let frame = PageFrame {
                sect,
                margin_area: Some((page.body.y, page.body.bottom())),
                origin: (x, sect.header),
                number: page.number,
                mirror: ctx.mirror,
            };
            let base = hf.defining_width(false, page.section, hid);
            let lay_header = |ctx: &mut Ctx, frame: PageFrame| {
                with_pin(ctx, id, sect, page.number, frame.margin_area, |ctx| {
                    with_pct_base(ctx, base, |c| layout_box(c, BoxInput::other(StoryRef::Part(id), &blocks, w, 0, Some(frame))))
                })
            };
            let header_measured = measured_for_body(sect, heads, page.hf_slot, id);
            let (laid, behind, front) = lay_header_box(ctx, frame, sect.header, page.body.y, header_measured, |ctx, frame| {
                let res = lay_header(ctx, frame);
                (res.0.height, res)
            });
            let mut items = laid.items;
            for it in &mut items {
                it.translate(x, sect.header);
            }
            page.header = behind.into_iter().chain(items).chain(front).collect();
            page.header_story = Some(id);
        }
        if let Some(id) = fid
            && let Some(part) = ctx.doc.parts.get(&id)
        {
            let blocks = part.blocks.clone();
            let base = hf.defining_width(true, page.section, fid);
            // The footer's height fixes where it sits, which page-relative floats need.
            let (h, ..) = with_pin(ctx, id, sect, page.number, None, |ctx| {
                with_pct_base(ctx, base, |c| layout_box(c, BoxInput::other(StoryRef::Part(id), &blocks, w, 0, None)).height)
            });
            let frame = PageFrame { sect, margin_area: None, origin: (x, sect.page_h - sect.footer - h), number: page.number, mirror: ctx.mirror };
            let (mut items, behind, front) = with_pin(ctx, id, sect, page.number, frame.margin_area, |ctx| {
                with_pct_base(ctx, base, |c| layout_box(c, BoxInput::other(StoryRef::Part(id), &blocks, w, 0, Some(frame))).items)
            });
            for it in &mut items {
                it.translate(x, sect.page_h - sect.footer - h);
            }
            page.footer = behind.into_iter().chain(items).chain(front).collect();
            page.footer_story = Some(id);
        }
    }
    ctx.fields.styleref = None;
    ctx.fields.chapter_prefix.clear();
}

/// Mirrored margins: even pages have the inside margin (and gutter) on the right, so their
/// header, text, notes and footer move to start at the outside margin. Page borders, measured
/// from the page edge, stay.
pub(crate) fn mirror_even_pages(pages: &mut [Page], sections: &[(usize, &SectionProps)]) {
    for page in pages.iter_mut().filter(|p| p.number % 2 == 0) {
        let Some((_, s)) = sections.get(page.section) else { continue };
        let dx = s.margin_right - s.margin_left - s.gutter;
        if dx.abs() < 0.001 || !dx.is_finite() {
            continue;
        }
        let borders = page_border_rules(s).len();
        for it in page.items.iter_mut().skip(borders).chain(page.header.iter_mut()).chain(page.footer.iter_mut()) {
            it.translate(dx, 0.0);
        }
        page.body.x += dx;
    }
}
