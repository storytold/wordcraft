//! A text box's text (Shape Format › Text): which way it runs (Text Direction), where it sits
//! between the box's edges (Align Text), and linked boxes, whose text continues from one box in
//! the next (Create Link).
//!
//! The text is laid out in the box's own frame (lines `len` long, stacking `across` deep), cut to
//! what fits, aligned, then turned onto the page as a table cell's turned text is. A chain of
//! linked boxes lays out the first box's story and gives each box the next stretch of it: the
//! sizes come from the boxes' shapes, so a box shows the same text wherever it is laid out (one
//! sized as a share of the page or a margin, at its size on the page the pass before drew it on).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use wordcraft_doc::para::{Float, InlineObject, Wrap};
use wordcraft_doc::props::{TextDirection, TextVert, VAlign};
use wordcraft_doc::section::SectionStart;
use wordcraft_doc::{Block, Blocks, Path, StoryRef, TextBody};
use wordcraft_geom::Rect;

use crate::{BoxInput, Ctx, Placed, fit_box, layout_box};

/// Linked text boxes for one layout, worked out when a linked box is first laid out.
#[derive(Default)]
pub(crate) struct Chains {
    built: bool,
    /// Box → (chain, place in it).
    member: HashMap<u32, (usize, usize)>,
    chains: Vec<Vec<u32>>,
    /// Each chain's text split over its boxes: per box, items in its unturned frame. A layout made
    /// only to measure takes back the splits it adds ([`crate::ctx::Retained`]).
    flows: crate::ctx::Journaled<usize, Vec<Vec<Placed>>>,
    /// Linked boxes sized as a share of the page or a margin that the pass before drew on an even
    /// page ([`chain_pages`]): their text is split at the size they have there.
    pages: Arc<ChainPages>,
}

/// Where the previous pass drew share-sized linked boxes.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct ChainPages {
    even: BTreeSet<u32>,
    /// First-page parts first shown by a continuous/next-column section, per box.
    headers: BTreeMap<u32, (usize, bool)>,
}

impl Chains {
    pub(crate) fn with_pages(pages: Arc<ChainPages>) -> Self {
        Chains { pages, ..Default::default() }
    }

    /// Where the chains split from now on start ([`Chains::rollback`]).
    pub(crate) fn mark(&self) -> usize {
        self.flows.mark()
    }

    /// Forget the chains split since `mark`: splitting a chain counts its list numbers, equations
    /// and box, so the layout that is kept splits it again.
    pub(crate) fn rollback(&mut self, mark: usize) {
        self.flows.rollback(mark);
    }

    fn build(&mut self, doc: &wordcraft_doc::Document) {
        if self.built {
            return;
        }
        self.built = true;
        if !doc.parts.values().any(|p| p.body.next.is_some()) {
            return;
        }
        self.chains = doc.text_box_chains();
        for (ci, c) in self.chains.iter().enumerate() {
            for (k, id) in c.iter().enumerate() {
                self.member.insert(*id, (ci, k));
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Boxes expanded inside the outermost box expanded last, and the most so far, for tests.
    static NESTED_EXPANSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static MOST_NESTED_EXPANSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Start expanding text box story `id` on the layout's budget ([`wordcraft_doc::BoxBudget::enter`]).
fn enter_box(ctx: &mut Ctx, id: u32) -> bool {
    #[cfg(test)]
    let nested = ctx.boxes.inside();
    let entered = ctx.boxes.enter(id);
    #[cfg(test)]
    if entered {
        let n = if nested { NESTED_EXPANSIONS.with(|c| c.get()) + 1 } else { 0 };
        NESTED_EXPANSIONS.with(|c| c.set(n));
        MOST_NESTED_EXPANSIONS.with(|c| c.set(c.get().max(n)));
    }
    entered
}

/// The story text box `id` shows: the first box's, for a box linked from another.
pub(crate) fn shown_story(ctx: &mut Ctx, id: u32) -> u32 {
    ctx.chains.build(ctx.doc);
    match ctx.chains.member.get(&id) {
        Some((ci, _)) => ctx.chains.chains.get(*ci).and_then(|c| c.first()).copied().unwrap_or(id),
        None => id,
    }
}

/// Line length and the depth lines stack in, for a `w` × `h` box whose text runs as `body`
/// says, inside its internal margins.
fn frame(body: &TextBody, w: f32, h: f32) -> (f32, f32) {
    let (w, h) = (wordcraft_geom::finite(w), wordcraft_geom::finite(h));
    let [l, t, r, b] = body.insets_pt();
    let (along, across) = match body.vert.turn() {
        TextDirection::Horizontal => (w - l - r, h - t - b),
        _ => (h - t - b, w - l - r),
    };
    (along.max(12.0), across)
}

/// The width stacked text is laid out in (a paragraph's narrowest).
const STACK_WIDTH: f32 = 12.0;

/// Lay `blocks` of story `id` out in lines `len` long; stacked text one letter to a line.
fn lay(ctx: &mut Ctx, id: u32, blocks: &Blocks, len: f32, vert: TextVert, depth: usize) -> Vec<Placed> {
    let story = StoryRef::Part(id);
    if vert == TextVert::Stacked {
        // One letter to a line: words may break anywhere, and each letter takes the narrowest
        // line a paragraph gets (the spacing after it doesn't show).
        let stacked: Blocks = blocks
            .iter()
            .map(|b| match &**b {
                Block::Para(p) => {
                    let mut p = p.clone();
                    p.props.word_wrap = Some(false);
                    for r in &mut p.runs {
                        r.props.spacing = Some(STACK_WIDTH);
                    }
                    p.touch();
                    Arc::new(Block::Para(p))
                }
                _ => b.clone(),
            })
            .collect();
        return layout_box(ctx, BoxInput::other(story, &stacked, STACK_WIDTH, depth + 1, None)).items;
    }
    layout_box(ctx, BoxInput::other(story, blocks, len, depth + 1, None)).items
}

/// The items showing text box `id` in its frame `rect` (page coordinates): its text, or its
/// share of a linked chain's, cut to what fits, aligned and turned as the box says.
pub(crate) fn box_items(ctx: &mut Ctx, id: u32, rect: Rect, depth: usize) -> Vec<Placed> {
    let body = ctx.doc.parts.get(&id).map(|p| p.body).unwrap_or_default();
    let (len, across) = frame(&body, rect.w, rect.h);
    // The layout kept shows a box laid out again as the first layout showed it ([`Takes`]).
    let key = (id, [rect.w.to_bits(), rect.h.to_bits()]);
    let kept = !ctx.boxes.measuring();
    let shown = match kept.then(|| ctx.takes.next(key)).flatten() {
        Some(shown) => shown,
        None => match chain_share(ctx, id, depth) {
            Some(items) => Some(items),
            None if !enter_box(ctx, id) => None,
            None => {
                let blocks = ctx.doc.parts.get(&id).map(|p| p.blocks.clone()).unwrap_or_default();
                let inner = lay(ctx, id, &blocks, len, body.vert, depth);
                ctx.boxes.leave();
                // Text that doesn't fit inside the margins is hidden, as in Word; a box that
                // resizes to fit its text shows it all (#743).
                Some(if body.auto_fit { inner } else { fit_box(inner, across) })
            }
        },
    };
    if kept {
        ctx.takes.record(key, &shown);
    }
    shown.map_or_else(Vec::new, |items| place(items, &body, rect, across))
}

/// A text box shown by a layout: its story and frame size (as bits), and its text in its frame,
/// or `None` if the budget left it blank.
pub(crate) type Shown = (u32, [u32; 2], Option<Vec<Placed>>);

/// The text boxes the layout kept shows while a turned table cell is laid out, in order, so that
/// laying the cell out again (at another length, [`crate::table::lay_out_again`]) shows the same
/// ones with the same text without laying them out, or counting them, again: the budget the first
/// layout spent isn't spent twice, and boxes it left blank stay blank. Layouts that only measure
/// leave them alone.
#[derive(Default)]
pub(crate) struct Takes {
    open: Vec<Take>,
}

enum Take {
    /// A first layout: the boxes it shows.
    Record(Vec<Shown>),
    /// A layout again: the boxes the first one showed, the next one, and whether they still match.
    Play(Vec<Shown>, usize, bool),
}

impl Takes {
    /// Start noting the boxes a layout shows ([`Takes::end_record`]).
    pub(crate) fn start_record(&mut self) {
        self.open.push(Take::Record(Vec::new()));
    }

    /// The boxes shown since [`Takes::start_record`].
    pub(crate) fn end_record(&mut self) -> Vec<Shown> {
        match self.open.pop() {
            Some(Take::Record(shown)) => shown,
            _ => Vec::new(),
        }
    }

    /// Show `shown` (noted by a first layout) again in order, until [`Takes::end_play`].
    pub(crate) fn start_play(&mut self, shown: Vec<Shown>) {
        self.open.push(Take::Play(shown, 0, true));
    }

    pub(crate) fn end_play(&mut self) {
        self.open.pop();
    }

    /// The box `key` shows next in the layouts being done again: from the innermost one whose
    /// boxes still match (each moves on to its next box).
    fn next(&mut self, key: (u32, [u32; 2])) -> Option<Option<Vec<Placed>>> {
        let mut found = None;
        for take in &mut self.open {
            if let Take::Play(shown, at, ok) = take {
                let here = shown.get(*at).filter(|(id, size, _)| (*id, *size) == key);
                *ok &= here.is_some();
                *at += 1;
                if *ok {
                    found = here.map(|(.., items)| items.clone());
                }
            }
        }
        found
    }

    /// Note box `key` showing `shown` in the first layouts being done.
    fn record(&mut self, key: (u32, [u32; 2]), shown: &Option<Vec<Placed>>) {
        for take in &mut self.open {
            if let Take::Record(all) = take {
                all.push((key.0, key.1, shown.clone()));
            }
        }
    }
}

/// The height of a `w` wide text box `id` that resizes to fit its text (`a:spAutoFit`): its text's
/// depth plus its top and bottom margins, as Word fits it when laying the document out. `None`
/// for a box that keeps its own height: one that doesn't resize, with turned text, or linked.
pub(crate) fn fitted_height(ctx: &mut Ctx, id: u32, w: f32) -> Option<f32> {
    let body = ctx.doc.parts.get(&id).map(|p| p.body)?;
    if !body.auto_fit || body.vert.turn() != TextDirection::Horizontal || body.next.is_some() {
        return None;
    }
    ctx.chains.build(ctx.doc);
    if ctx.chains.member.contains_key(&id) || !enter_box(ctx, id) {
        return None;
    }
    let blocks = ctx.doc.parts.get(&id).map(|p| p.blocks.clone()).unwrap_or_default();
    let (len, _) = frame(&body, w, 0.0);
    // Measuring doesn't count the box's list numbers and equations: `box_items` lays it out again.
    let snap = (ctx.counters.clone(), ctx.eq_count);
    let items = lay(ctx, id, &blocks, len, body.vert, 0);
    (ctx.counters, ctx.eq_count) = snap;
    ctx.boxes.leave();
    let [_, t, _, b] = body.insets_pt();
    let h = extent(&items) + t + b;
    h.is_finite().then_some(h)
}

/// Move items laid out in a box's frame onto the page: aligned in the `across` room (top,
/// middle, bottom; for turned text, from the side its lines start on) and turned.
fn place(mut items: Vec<Placed>, body: &TextBody, rect: Rect, across: f32) -> Vec<Placed> {
    let used = extent(&items);
    let off = match body.anchor {
        VAlign::Top => 0.0,
        VAlign::Center => ((across - used) / 2.0).max(0.0),
        VAlign::Bottom => (across - used).max(0.0),
    };
    let turn = body.vert.turn();
    let [l, t, r, b] = body.insets_pt();
    let (ox, oy) = match turn {
        TextDirection::Horizontal => (rect.x + l, rect.y + t + off),
        // Top-to-bottom lines stack from the right edge, bottom-to-top ones from the left.
        TextDirection::Down => (rect.right() - r - off, rect.y + t),
        TextDirection::Up => (rect.x + l + off, rect.bottom() - b),
    };
    for it in &mut items {
        it.turn(turn, ox, oy);
    }
    items
}

/// How deep laid-out items reach below their frame's top.
fn extent(items: &[Placed]) -> f32 {
    let mut bottom = 0.0f32;
    for it in items {
        let b = match it {
            _ if it.turned_bounds().is_some() => it.turned_bounds().map_or(0.0, |r| r.bottom()),
            Placed::Lines { para, l0, l1, y, .. } => {
                let (Some(first), Some(last)) = (para.lines.get(*l0), l1.checked_sub(1).and_then(|k| para.lines.get(k))) else { continue };
                y + last.top + last.height - first.top
            }
            Placed::Rule { y0, y1, .. } => y0.max(*y1),
            Placed::Fill { rect, .. }
            | Placed::Image { rect, .. }
            | Placed::Shape { rect, .. }
            | Placed::Graphic { rect, .. }
            | Placed::Clip { rect, .. }
            | Placed::Cell { rect, .. }
            | Placed::Object { rect, .. } => rect.bottom(),
        };
        if b.is_finite() {
            bottom = bottom.max(b);
        }
    }
    bottom
}

/// The boxes `ids` of the body sized as a share of the page or a margin (#6770), floating (one in
/// line with text keeps its own size), each with its own size, placement and anchor block.
fn shared_boxes<'d>(doc: &'d wordcraft_doc::Document, ids: Option<&BTreeSet<u32>>) -> Vec<(u32, f32, f32, &'d Float, usize)> {
    let mut out = Vec::new();
    for (bi, b) in doc.body.iter().enumerate() {
        let Block::Para(p) = &**b else { continue };
        out.extend(p.objects.iter().filter_map(|o| shared_box(o, ids)).map(|(id, w, h, float)| (id, w, h, float, bi)));
    }
    out
}

/// Object `o` of a story's top-level paragraph, if it is a box of `ids` sized as a share of the
/// page or a margin and floating: its id, own size and placement.
fn shared_box<'d>(o: &'d InlineObject, ids: Option<&BTreeSet<u32>>) -> Option<(u32, f32, f32, &'d Float)> {
    let (InlineObject::Shape { story: Some(id), .. }, Some((w, h, float))) = (o, o.frame()) else { return None };
    if ids.is_some_and(|ids| !ids.contains(id)) || float.wrap == Wrap::Inline || (float.rel_w.is_none() && float.rel_h.is_none()) {
        return None;
    }
    Some((*id, w, h, float))
}

/// The sizes a chain's boxes `ids` split its text at: their shapes', or for a floating box in the
/// body or in a header or footer sized as a share of the page or a margin (#6770), that share of
/// its page, as it is drawn there ([`crate::floats::relative_size`]). The text is split before the
/// boxes are placed, so a body box's page is the one the pass before drew it on ([`chain_pages`]),
/// at first an odd one: only inside and outside margins, and left and right ones with mirror
/// margins, tell the two apart. A first page's part takes the first section that shows it (one
/// with a different first page, its own part or one it inherits, that starts a page: a continuous
/// one only when no such section shows it), on an even page when that
/// section's numbers restart at an even one once its odd- or even-page start has moved them, or
/// when it starts on an even page without restarting, as pagination does ([`crate::headers::section_side`]). Other parts take the first section naming
/// them, on an even page when that is the even pages' part (#9786). If the first use of a
/// first-page part is in a continuous/next-column section, use the section of that page as
/// found by the previous pass.
fn chain_sizes(ctx: &Ctx, ids: &BTreeSet<u32>) -> std::collections::BTreeMap<u32, (f32, f32)> {
    let mut sizes = ctx.doc.text_box_sizes(ids);
    let sections = ctx.doc.sections();
    let mut share = |id: u32, w: f32, h: f32, float: &Float, sect: &wordcraft_doc::SectionProps, even: bool| {
        let number = if even || ctx.chains.pages.even.contains(&id) { 2 } else { 1 };
        let page = crate::page::PageFrame { sect, margin_area: None, origin: (0.0, 0.0), number, mirror: ctx.mirror };
        sizes.insert(id, crate::floats::relative_size(&page, float, w, h));
    };
    for (id, w, h, float, bi) in shared_boxes(ctx.doc, Some(ids)) {
        let sect = sections.iter().find(|(end, _)| *end >= bi).map_or(&ctx.doc.last_section, |(_, s)| *s);
        share(id, w, h, float, sect, false);
    }
    let mut size_part = |part: &wordcraft_doc::Part, sect: &wordcraft_doc::SectionProps, even: bool| {
        for b in &part.blocks {
            let Block::Para(p) = &**b else { continue };
            for (id, w, h, float) in p.objects.iter().filter_map(|o| shared_box(o, Some(ids))) {
                let (sect, even) =
                    ctx.chains.pages.headers.get(&id).and_then(|&(si, even)| sections.get(si).map(|(_, s)| (*s, even))).unwrap_or((sect, even));
                share(id, w, h, float, sect, even);
            }
        }
    };
    let mut named = BTreeSet::new();
    let header_sets: [fn(&wordcraft_doc::SectionProps) -> wordcraft_doc::section::HeaderSet; 2] = [|s| s.headers, |s| s.footers];
    // A section that starts part-way down a page shows no first page's part
    // ([`crate::headers::begins_section`]), and whether a continuous one starts at the top of a
    // page is only known once the pages are laid out: so a part takes such a section only when no
    // section that starts a page of its own shows it.
    for may_share_page in [false, true] {
        for set_of in header_sets {
            let mut first = None;
            for (si, (_, sect)) in sections.iter().enumerate() {
                first = set_of(sect).first.or(first);
                // The first section starts on a new page whatever its start says.
                let start = if si == 0 { SectionStart::NextPage } else { sect.start };
                let shares_page = matches!(start, SectionStart::Continuous | SectionStart::NextColumn);
                if !sect.title_page || shares_page && !may_share_page {
                    continue;
                }
                let Some(part) = first.filter(|p| named.insert(*p)).and_then(|p| ctx.doc.parts.get(&p)) else { continue };
                let restart = crate::headers::section_side(start, sect.page_num_start, 0, 0, false, false).1;
                // Without a restart, an even-page start still begins on an even page.
                let even = restart.map_or(start == SectionStart::EvenPage, |n| n.is_multiple_of(2));
                size_part(part, sect, even);
            }
        }
    }
    for (_, sect) in &sections {
        for set in [sect.headers, sect.footers] {
            for (part, even) in [(set.first, false), (set.default, false), (set.even, true)] {
                let Some(part) = part.filter(|p| named.insert(*p)).and_then(|p| ctx.doc.parts.get(&p)) else { continue };
                size_part(part, sect, even);
            }
        }
    }
    sizes
}

/// Most layout passes done again for [`chain_pages`]: a box the text split anew moves to a page of
/// the other kind can move back, so the passes stop.
pub(crate) const MAX_CHAIN_PASSES: usize = 2;

/// Whether this is the first use of a first-page part and its section can begin a page
/// despite a continuous/next-column start. Remember other first-page uses too, so a later
/// section inheriting the part cannot replace the earlier use.
fn first_page_section(page: &crate::Page, part: u32, sections: &[(usize, &wordcraft_doc::SectionProps)], seen: &mut BTreeSet<u32>) -> bool {
    if page.hf_slot != crate::HfSlot::First || !seen.insert(part) || page.section == 0 {
        return false;
    }
    sections.get(page.section).is_some_and(|(_, s)| matches!(s.start, SectionStart::Continuous | SectionStart::NextColumn))
}

#[cfg(test)]
mod first_page_tests {
    use super::*;
    use crate::{HfSlot, Page};

    #[test]
    fn only_the_first_use_of_a_first_page_part_can_select_a_shared_start() {
        let props = |start| wordcraft_doc::SectionProps { start, ..Default::default() };
        let sections =
            [props(SectionStart::NextPage), props(SectionStart::Continuous), props(SectionStart::NextColumn), props(SectionStart::NextPage)];
        let sections: Vec<_> = sections.iter().map(|s| (0, s)).collect();
        let page = |section, hf_slot| Page { section, hf_slot, ..Default::default() };
        let mut seen = BTreeSet::new();
        for slot in [HfSlot::Default, HfSlot::Even] {
            assert!(!first_page_section(&page(1, slot), 10, &sections, &mut seen));
        }
        assert!(first_page_section(&page(1, HfSlot::First), 10, &sections, &mut seen));
        assert!(first_page_section(&page(2, HfSlot::First), 11, &sections, &mut seen));
        assert!(!first_page_section(&page(0, HfSlot::First), 12, &sections, &mut seen));
        assert!(!first_page_section(&page(1, HfSlot::First), 12, &sections, &mut seen));
        assert!(!first_page_section(&page(3, HfSlot::First), 13, &sections, &mut seen));
        assert!(!first_page_section(&page(2, HfSlot::First), 13, &sections, &mut seen));
    }
}

/// Find the even-page body boxes and first-page parts that need their drawn section's size.
/// The next pass splits their chains at the sizes found here ([`chain_sizes`]).
pub(crate) fn chain_pages(doc: &wordcraft_doc::Document, pages: &[crate::Page]) -> ChainPages {
    let linked: BTreeSet<u32> = doc.text_box_chains().into_iter().flatten().collect();
    if linked.is_empty() {
        return ChainPages::default();
    }
    let shared: HashMap<u32, usize> = shared_boxes(doc, Some(&linked)).into_iter().map(|(id, .., bi)| (id, bi)).collect();
    let mut even = BTreeSet::new();
    let mut headers = BTreeMap::new();
    let sections = doc.sections();
    let mut seen = BTreeSet::new();
    for page in pages {
        for (part, items) in [(page.header_story, &page.header), (page.footer_story, &page.footer)] {
            let Some(part) = part else { continue };
            if !first_page_section(page, part, &sections, &mut seen) {
                continue;
            }
            for it in items {
                let Placed::Object { story: StoryRef::Part(story), path, off, .. } = it else { continue };
                if *story != part || path.0.len() != 1 {
                    continue;
                }
                let Some((id, ..)) = doc.para(StoryRef::Part(part), path).and_then(|p| p.object_at(*off)).and_then(|o| shared_box(o, Some(&linked)))
                else {
                    continue;
                };
                headers.insert(id, (page.section, page.number.is_multiple_of(2)));
            }
        }
        if !page.number.is_multiple_of(2) {
            continue;
        }
        for it in &page.items {
            let Placed::Object { story: StoryRef::Body, path, off, .. } = it else { continue };
            let Some(InlineObject::Shape { story: Some(id), .. }) = doc.para(StoryRef::Body, path).and_then(|p| p.object_at(*off)) else { continue };
            if shared.get(id).is_some_and(|&bi| path.0.len() == 1 && path.0.first().map(|&b| b as usize) == Some(bi)) {
                even.insert(*id);
            }
        }
    }
    ChainPages { even, headers }
}

/// Box `id`'s share of its chain's text (items in its unturned frame), if it is linked. A chain
/// the budget doesn't let in here ([`wordcraft_doc::BoxBudget::enter`]) gives the box nothing and
/// isn't split: whether it is let in depends on where the box is (inside which boxes, after how
/// much work in its outermost box), so a box of the chain elsewhere (in the body) tries again.
fn chain_share(ctx: &mut Ctx, id: u32, depth: usize) -> Option<Vec<Placed>> {
    ctx.chains.build(ctx.doc);
    let (ci, k) = *ctx.chains.member.get(&id)?;
    if !ctx.chains.flows.contains_key(&ci) {
        let chain = ctx.chains.chains.get(ci).cloned().unwrap_or_default();
        let Some(flow) = flow(ctx, &chain, depth) else { return Some(Vec::new()) };
        ctx.chains.flows.insert(ci, flow);
    }
    Some(ctx.chains.flows.get(&ci).and_then(|f| f.get(k)).cloned().unwrap_or_default())
}

/// Where a box's text starts: the line holding byte `byte` of paragraph `path`.
struct Cut {
    path: Path,
    byte: usize,
}

/// Most work a chain's story is laid out for, summed over its layouts. Each distinct line length
/// (and text direction) lays the whole story out again and is kept while the chain is split, so
/// a chain of boxes that each differ in width multiplies its story's layout work and memory by
/// its widths. A layout costs the lines and other items it gives, or its story's text at
/// [`STORY_BYTES_PER_WORK`] bytes a unit, whichever is more: text that gives few lines (hidden,
/// deleted, very wide lines, or cut by a box inside) still costs what shaping it does. So the
/// layouts of a chain shape at most about 64 MB of text, plus the one that crosses the cap and
/// the first in each other direction. Within this every box of an ordinary story (even all
/// [`wordcraft_doc::MAX_LINKED_BOXES`]) keeps its exact width; past it, a box whose length isn't
/// among those laid out takes the nearest narrower one laid out in its text direction, so its
/// lines still fit across it (they stop short of its far edge), else the narrowest, whose lines
/// are longer than the box. Only a huge story gets there.
pub(crate) const MAX_FLOW_WORK: usize = 1_000_000;

/// Bytes of story text that cost one unit of [`MAX_FLOW_WORK`]: about a line's worth.
pub(crate) const STORY_BYTES_PER_WORK: usize = 64;

#[cfg(test)]
thread_local! {
    /// A smaller cap for tests, so a short story can reach it.
    pub(crate) static FLOW_WORK_CAP: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_FLOW_WORK) };
    /// How many times chains' stories have been laid out, for tests.
    pub(crate) static FLOW_LAYOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn flow_work_cap() -> usize {
    #[cfg(test)]
    return FLOW_WORK_CAP.with(|c| c.get());
    #[cfg(not(test))]
    MAX_FLOW_WORK
}

/// What laying `items` out cost: its lines and other items (a clipped group's members, nested
/// ones too, each count, its lines each).
pub(crate) fn flow_work(items: &[Placed]) -> usize {
    let cap = flow_work_cap();
    items.iter().map(|it| super::placed_cost_by(it, cap, line_count)).fold(0, usize::saturating_add)
}

/// One for an item, or its lines for a run of lines.
fn line_count(it: &Placed) -> usize {
    match it {
        Placed::Lines { l0, l1, .. } => l1.saturating_sub(*l0).max(1),
        _ => 1,
    }
}

/// The work laying `blocks` out costs whatever it gives (see [`MAX_FLOW_WORK`]): its text's
/// bytes, tables' cells too, over [`STORY_BYTES_PER_WORK`].
fn story_work(blocks: &Blocks) -> usize {
    let mut bytes = 0usize;
    let mut stack: Vec<&Arc<Block>> = blocks.iter().collect();
    while let Some(b) = stack.pop() {
        match &**b {
            Block::Para(p) => bytes = bytes.saturating_add(p.text.len()),
            Block::Table(t) => stack.extend(t.rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.blocks)),
        }
    }
    bytes / STORY_BYTES_PER_WORK
}

/// Line lengths are told apart to a twentieth of a point (a twip): resized boxes a hair apart
/// share one layout. Stacked text is laid out at [`STACK_WIDTH`] whatever the box's size.
fn flow_key(len: f32, vert: TextVert) -> (i32, TextVert) {
    let len = if vert == TextVert::Stacked { STACK_WIDTH } else { len };
    ((len * 20.0).round() as i32, vert)
}

/// Split the text of `chain`'s first box over its boxes; `None` if the budget doesn't let the
/// chain in here.
fn flow(ctx: &mut Ctx, chain: &[u32], depth: usize) -> Option<Vec<Vec<Placed>>> {
    let Some(&head) = chain.first() else { return Some(Vec::new()) };
    if !enter_box(ctx, head) {
        return None;
    }
    let ids: BTreeSet<u32> = chain.iter().copied().collect();
    let sizes = chain_sizes(ctx, &ids);
    let blocks = ctx.doc.parts.get(&head).map(|p| p.blocks.clone()).unwrap_or_default();
    // Each box lays the whole story out at its own line length (the same list numbers every
    // time), sharing a layout with the boxes before it of the same length.
    let snap = (ctx.counters.clone(), ctx.eq_count);
    let mut after = None;
    let mut layouts: Vec<((i32, TextVert), Vec<Placed>)> = Vec::new();
    // Work done by the layouts so far (see `MAX_FLOW_WORK`).
    let mut work = 0usize;
    let floor = story_work(&blocks);
    let mut out = Vec::with_capacity(chain.len());
    // Where the next box's text starts: `Some(None)` at the beginning, `None` when all is shown.
    let mut start: Option<Option<Cut>> = Some(None);
    for id in chain {
        let Some(cut) = start.take() else {
            out.push(Vec::new());
            continue;
        };
        let body = ctx.doc.parts.get(id).map(|p| p.body).unwrap_or_default();
        let (w, h) = sizes.get(id).copied().unwrap_or((0.0, 0.0));
        let (len, across) = frame(&body, w, h);
        let key = flow_key(len, body.vert);
        // Past the work cap the box takes the nearest layout in its direction: the widest line length
        // that fits it, else the narrowest. The first box in a direction is laid out (one more
        // layout for each of the few directions at most).
        let near = || layouts.iter().filter(|((_, v), _)| *v == key.1).min_by_key(|((k, _), _)| (*k > key.0, k.abs_diff(key.0)));
        let kept = layouts.iter().find(|(k, _)| *k == key).or_else(|| if work >= flow_work_cap() { near() } else { None });
        let items = match kept {
            Some((_, items)) => items.clone(),
            None => {
                (ctx.counters, ctx.eq_count) = (snap.0.clone(), snap.1);
                let items = lay(ctx, head, &blocks, len, body.vert, depth);
                after.get_or_insert_with(|| (ctx.counters.clone(), ctx.eq_count));
                #[cfg(test)]
                FLOW_LAYOUTS.with(|c| c.set(c.get().saturating_add(1)));
                work = work.saturating_add(flow_work(&items).max(floor));
                layouts.push((key, items.clone()));
                items
            }
        };
        let items = match &cut {
            None => items,
            Some(cut) => match cut_y(&items, cut) {
                Some(top) => from_y(items, top),
                None => {
                    out.push(Vec::new());
                    continue;
                }
            },
        };
        let (kept, next) = fit_flow(items, across);
        start = next.map(Some);
        out.push(kept);
    }
    if let Some(a) = after {
        (ctx.counters, ctx.eq_count) = a;
    }
    ctx.boxes.leave();
    Some(out)
}

/// Where `cut` is in a layout: the top of the line holding its byte.
fn cut_y(items: &[Placed], cut: &Cut) -> Option<f32> {
    items.iter().find_map(|it| match it {
        Placed::Lines { path, para, l0, l1, y, .. } if *path == cut.path => {
            let first = para.lines.get(*l0)?;
            let k = (*l0..*l1).find(|k| para.lines.get(*k).is_some_and(|l| l.stop > cut.byte)).unwrap_or(l1.saturating_sub(1).max(*l0));
            para.lines.get(k).map(|l| y + l.top - first.top)
        }
        _ => None,
    })
}

/// The items from `top` down, moved up to start at 0.
fn from_y(items: Vec<Placed>, top: f32) -> Vec<Placed> {
    let lim = top - 0.5;
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        if let Some(r) = it.turned_bounds() {
            if r.y >= lim {
                out.push(it);
            }
            continue;
        }
        match it {
            Placed::Lines { story, path, para, l0, l1, x, y, turn } => {
                let Some(first) = para.lines.get(l0) else { continue };
                let Some(k) = (l0..l1).find(|k| para.lines.get(*k).is_some_and(|l| y + l.top - first.top >= lim)) else { continue };
                let ky = para.lines.get(k).map_or(y, |l| y + l.top - first.top);
                out.push(Placed::Lines { story, path, para, l0: k, l1, x, y: ky, turn });
            }
            Placed::Fill { rect, color } if rect.bottom() > lim => {
                let y0 = rect.y.max(top);
                out.push(Placed::Fill { rect: Rect::new(rect.x, y0, rect.w, rect.bottom() - y0), color });
            }
            Placed::Rule { y0, y1, .. } if y0.max(y1) >= lim => out.push(it),
            Placed::Image { rect, .. }
            | Placed::Shape { rect, .. }
            | Placed::Graphic { rect, .. }
            | Placed::Clip { rect, .. }
            | Placed::Cell { rect, .. }
            | Placed::Object { rect, .. }
                if rect.y >= lim =>
            {
                out.push(it)
            }
            _ => {}
        }
    }
    for it in &mut out {
        it.translate(0.0, -top);
    }
    out
}

/// What fits in `across` (see [`fit_box`]), and where the text left over starts.
fn fit_flow(items: Vec<Placed>, across: f32) -> (Vec<Placed>, Option<Cut>) {
    let limit = across + 0.5;
    let mut kept_line = false;
    let mut cut: Option<(f32, Cut)> = None;
    for it in &items {
        if it.turned_bounds().is_some() {
            continue;
        }
        let Placed::Lines { path, para, l0, l1, y, .. } = it else { continue };
        let Some(first) = para.lines.get(*l0) else { continue };
        for k in *l0..*l1 {
            let Some(l) = para.lines.get(k) else { break };
            let ly = y + l.top - first.top;
            if ly + l.height > limit && kept_line {
                if cut.as_ref().is_none_or(|(cy, _)| ly < *cy) {
                    cut = Some((ly, Cut { path: path.clone(), byte: l.start }));
                }
                break;
            }
            kept_line = true;
        }
    }
    (fit_box(items, across), cut.map(|(_, c)| c))
}
