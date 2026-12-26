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

use crate::{BoxInput, BoxLayout, Ctx, LineFit, Placed, fit_box, layout_box};

/// Linked text boxes for one layout, worked out when a linked box is first laid out.
#[derive(Default)]
pub(crate) struct Chains {
    built: bool,
    /// Box → (chain, place in it).
    member: HashMap<u32, (usize, usize)>,
    chains: Vec<Vec<u32>>,
    /// Each chain's text split over its boxes: per box, items in its unturned frame.
    flows: HashMap<usize, Vec<Vec<Placed>>>,
    /// Linked boxes sized as a share of the page or a margin that the pass before drew on an even
    /// page ([`chain_pages`]): their text is split at the size they have there.
    pages: Arc<ChainPages>,
    /// While a chain's story is laid out for a box that goes on with a paragraph the box before it
    /// cut: that paragraph (by address) and the byte its line starts at ([`Chains::break_in`]).
    split: Option<(usize, usize)>,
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

    /// The byte a line of `p` starts at, whatever fits before it, while a chain's story is laid
    /// out for a box that goes on with `p` from there ([`flow`]).
    pub(crate) fn break_in(&self, p: &wordcraft_doc::Paragraph) -> Option<usize> {
        self.split.filter(|(at, _)| *at == std::ptr::from_ref(p).addr()).map(|(_, byte)| byte)
    }

    /// While `copy`, a copy of paragraph `p` laid out in its place (one going on from the line of
    /// the paragraph before, whose mark is hidden), is laid out: its line starts where `p`'s
    /// would ([`Chains::break_in`]). What to put back after it ([`Chains::put_back`]).
    pub(crate) fn follow(&mut self, p: &wordcraft_doc::Paragraph, copy: Option<&wordcraft_doc::Paragraph>) -> Option<Option<(usize, usize)>> {
        let (copy, byte) = (copy?, self.break_in(p)?);
        Some(self.split.replace((std::ptr::from_ref(copy).addr(), byte)))
    }

    /// Put back the split [`Chains::follow`] replaced, if it did.
    pub(crate) fn put_back(&mut self, followed: Option<Option<(usize, usize)>>) {
        if let Some(split) = followed {
            self.split = split;
        }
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
    lay_blocks(ctx, id, blocks, len, vert, depth).items
}

/// [`lay`], with what says which block each item is of.
fn lay_blocks(ctx: &mut Ctx, id: u32, blocks: &Blocks, len: f32, vert: TextVert, depth: usize) -> BoxLayout {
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
        return layout_box(ctx, BoxInput::other(story, &stacked, STACK_WIDTH, depth + 1, None));
    }
    layout_box(ctx, BoxInput::other(story, blocks, len, depth + 1, None))
}

/// The items showing text box `id` in its frame `rect` (page coordinates): its text, or its
/// share of a linked chain's, cut to what fits, aligned and turned as the box says.
pub(crate) fn box_items(ctx: &mut Ctx, id: u32, rect: Rect, depth: usize) -> Vec<Placed> {
    let body = ctx.doc.parts.get(&id).map(|p| p.body).unwrap_or_default();
    let (len, across) = frame(&body, rect.w, rect.h);
    let items = match chain_share(ctx, id, depth) {
        Some(items) => items,
        None => {
            if !ctx.boxes.enter(id) {
                return Vec::new();
            }
            let blocks = ctx.doc.parts.get(&id).map(|p| p.blocks.clone()).unwrap_or_default();
            let inner = lay(ctx, id, &blocks, len, body.vert, depth);
            ctx.boxes.leave();
            // Text that doesn't fit inside the margins is hidden, as in Word; a box that resizes
            // to fit its text shows it all (#743).
            if body.auto_fit { inner } else { fit_box(inner, across) }
        }
    };
    place(items, &body, rect, across)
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
    if ctx.chains.member.contains_key(&id) || !ctx.boxes.enter(id) {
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

/// Box `id`'s share of its chain's text (items in its unturned frame), if it is linked.
fn chain_share(ctx: &mut Ctx, id: u32, depth: usize) -> Option<Vec<Placed>> {
    ctx.chains.build(ctx.doc);
    let (ci, k) = *ctx.chains.member.get(&id)?;
    if !ctx.chains.flows.contains_key(&ci) {
        let chain = ctx.chains.chains.get(ci).cloned().unwrap_or_default();
        let flow = flow(ctx, &chain, depth);
        ctx.chains.flows.insert(ci, flow);
    }
    Some(ctx.chains.flows.get(&ci).and_then(|f| f.get(k)).cloned().unwrap_or_default())
}

/// Where a box's text starts: the line holding byte `byte` of paragraph `path`.
struct Cut {
    path: Path,
    byte: usize,
}

/// Most work a chain's story is laid out for, summed over its layouts. Each box whose line length
/// (or text direction) has no layout yet with a line starting where its text starts lays the
/// whole story out again, kept while the chain is split (with a layout of the paragraph it goes
/// on with from there, kept in the paragraph cache), so a chain of boxes that each differ in
/// width multiplies its story's layout work and memory by its boxes. A layout costs the lines and other items it gives, or its story's text at
/// [`STORY_BYTES_PER_WORK`] bytes a unit, whichever is more: text that gives few lines (hidden,
/// deleted, very wide lines, or cut by a box inside) still costs what shaping it does. So the
/// layouts of a chain shape at most about 64 MB of text, plus the one that crosses the cap and
/// the first in each other direction. Within this every box of an ordinary story (even all
/// [`wordcraft_doc::MAX_LINKED_BOXES`]) keeps its exact width; past it, a box whose length isn't
/// among those laid out takes the nearest narrower one laid out in its text direction, so its
/// lines still fit across it (they stop short of its far edge), else the narrowest, whose lines
/// are longer than the box. That layout is taken only when a line of it starts at the cut and
/// begins its row; else the box goes on with the layout the box before took its text from, at
/// that box's line length, when that one's does, else it is laid out: it never shows again what
/// the box before showed. Only a huge story gets there.
pub(crate) const MAX_FLOW_WORK: usize = 1_000_000;

/// Bytes of story text that cost one unit of [`MAX_FLOW_WORK`]: about a line's worth.
pub(crate) const STORY_BYTES_PER_WORK: usize = 64;

#[cfg(test)]
thread_local! {
    /// A smaller cap for tests, so a short story can reach it.
    pub(crate) static FLOW_WORK_CAP: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_FLOW_WORK) };
    /// How many times chains' stories have been laid out, for tests.
    pub(crate) static FLOW_LAYOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The most layouts a chain has kept at once while it is split, for tests.
    pub(crate) static FLOW_KEPT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

/// Split the text of `chain`'s first box over its boxes.
fn flow(ctx: &mut Ctx, chain: &[u32], depth: usize) -> Vec<Vec<Placed>> {
    let Some(&head) = chain.first() else { return Vec::new() };
    if !ctx.boxes.enter(head) {
        return vec![Vec::new(); chain.len()];
    }
    let story = StoryRef::Part(head);
    let ids: BTreeSet<u32> = chain.iter().copied().collect();
    let sizes = chain_sizes(ctx, &ids);
    let blocks = ctx.doc.parts.get(&head).map(|p| p.blocks.clone()).unwrap_or_default();
    // A box goes on with the layout the box before took its text from when its line length is
    // the same: that layout has a line starting right where the box before stopped; so does a
    // box with an earlier layout at its length that has a line starting there. Another box
    // lays the whole story out again at its own length (the same list numbers
    // every time) with a line starting there, whatever fits before it: the rest of a paragraph
    // the box before cut goes on at this box's length from the cut, as in Word, without its list
    // label or first-line indent again. A layout at this length alone could start that line
    // before the cut, and the box would show again what the box before showed (#4400).
    let snap = (ctx.counters.clone(), ctx.eq_count);
    let mut after = None;
    let mut layouts: Layouts = Vec::new();
    // The layout the box before took its text from (in `layouts`).
    let mut prev: Option<usize> = None;
    // Where in `layouts` the rest of a table a box goes on with is kept (`splice_rest`).
    let mut spliced: Option<usize> = None;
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
        // Past the work cap the box takes the nearest layout in its direction (the widest line
        // length that fits it, else the narrowest) when a line of it starts right at the cut,
        // beginning its row; else the layout the box before took its text from, whose line
        // does, at that box's length: a box never shows again what the box before showed. The first box in a
        // direction is laid out (one more layout for each of the few directions at most).
        let near = || {
            layouts
                .iter()
                .enumerate()
                .filter(|(_, l)| l.key.1 == key.1)
                .min_by_key(|(_, l)| (l.key.0 > key.0, l.key.0.abs_diff(key.0)))
                .map(|(i, _)| i)
        };
        // Neither has a line beginning its row at the cut (the box before's always has, unless
        // a box cut a row beside a floating object): it is laid out, as below the cap.
        let at_cut = |i: usize| match &cut {
            Some(c) => [Some(i), prev].into_iter().flatten().find(|&j| layouts.get(j).is_some_and(|l| starts_line(&l.items, story, c))),
            None => Some(i),
        };
        // A layout at this length already laid out with a line starting at the cut is the one a
        // new layout from the cut would give: the box goes on with it, rather than laying the
        // story out again (and keeping another copy of the cut paragraph's layout).
        let same = prev.filter(|&i| layouts.get(i).is_some_and(|l| l.key == key)).or_else(|| {
            (0..layouts.len()).find(|&i| {
                Some(i) != spliced && layouts.get(i).is_some_and(|l| l.key == key && cut.as_ref().is_none_or(|c| starts_line(&l.items, story, c)))
            })
        });
        let kept = same.or_else(|| if work >= flow_work_cap() { near().and_then(at_cut) } else { None });
        let at = match kept {
            Some(i) => i,
            None => {
                (ctx.counters, ctx.eq_count) = (snap.0.clone(), snap.1);
                let split = cut.as_ref().and_then(|c| split_at(ctx.doc, head, c));
                let outer = std::mem::replace(&mut ctx.chains.split, split);
                let laid = lay_blocks(ctx, head, &blocks, len, body.vert, depth);
                ctx.chains.split = outer;
                after.get_or_insert_with(|| (ctx.counters.clone(), ctx.eq_count));
                #[cfg(test)]
                FLOW_LAYOUTS.with(|c| c.set(c.get().saturating_add(1)));
                work = work.saturating_add(flow_work(&laid.items).max(floor));
                layouts.push(Laid { key, owners: laid.owners(), items: laid.items });
                layouts.len() - 1
            }
        };
        let before = prev.replace(at);
        let items = match (&cut, before) {
            (None, _) => layouts.get(at).map(|l| l.items.clone()).unwrap_or_default(),
            (Some(cut), before) => {
                match layouts.get(at).and_then(|own| go_on(before.filter(|&b| b != at).and_then(|b| layouts.get(b)), own, (story, &blocks), cut)) {
                    Some(GoOn::At(items)) => items,
                    Some(GoOn::Spliced(rest)) => {
                        // Kept as a layout of its own: the next box goes on from it. Only the box after
                        // goes on from it, so it takes the place of the one kept for the box before: a
                        // chain keeps one such rest of its story, however often its boxes cut a table.
                        work = work.saturating_add(flow_work(&rest.items));
                        let items = rest.items.clone();
                        let at = keep_spliced(&mut layouts, spliced, Laid { key, ..rest });
                        (spliced, prev) = (Some(at), Some(at));
                        items
                    }
                    None => {
                        out.push(Vec::new());
                        continue;
                    }
                }
            }
        };
        #[cfg(test)]
        FLOW_KEPT.with(|c| c.set(c.get().max(layouts.len())));
        let (kept, next) = fit_flow(items, story, across);
        start = next.map(Some);
        out.push(kept);
    }
    if let Some(a) = after {
        (ctx.counters, ctx.eq_count) = a;
    }
    ctx.boxes.leave();
    out
}

/// One of a chain's layouts ([`flow`]).
struct Laid {
    /// Its line length and text direction.
    key: (i32, TextVert),
    items: Vec<Placed>,
    /// The block of the story each of `items` is of ([`BoxLayout::owners`]).
    owners: Vec<u32>,
}

type Layouts = Vec<Laid>;

/// Keep `layout`, the rest of a table a box goes on with ([`splice_rest`]), in `layouts` in place
/// of the one kept before at `slot`, if any: where it is.
fn keep_spliced(layouts: &mut Layouts, slot: Option<usize>, layout: Laid) -> usize {
    match slot.filter(|&i| i < layouts.len()) {
        Some(i) => {
            layouts[i] = layout;
            i
        }
        None => {
            layouts.push(layout);
            layouts.len() - 1
        }
    }
}

/// The paragraph of story `head` that `cut` is in (by address) and its byte, for a layout whose
/// line starts there ([`Chains::break_in`]). At a paragraph's start a line starts anyway, but it
/// could go on from the line of the paragraph before, whose mark is hidden: byte 0 keeps it off
/// that line (`Joint::arrive`), which the box before showed.
fn split_at(doc: &wordcraft_doc::Document, head: u32, cut: &Cut) -> Option<(usize, usize)> {
    let p = doc.para(StoryRef::Part(head), &cut.path)?;
    Some((std::ptr::from_ref(p).addr(), cut.byte))
}

/// Whether a line of `story` in `items` starts right at `cut`: a box going on
/// from there with them shows nothing the box before showed.
/// The line must begin its row too: a box shows the rows from the one its text starts on
/// ([`from_y`]), so a line on the far side of a floating object would bring the row's near side,
/// text before the cut, along. Nor may the text after it be on a row above ([`passed_over`]).
fn starts_line(items: &[Placed], story: StoryRef, cut: &Cut) -> bool {
    items.iter().enumerate().any(|(i, it)| match it {
        Placed::Lines { story: s, path, para, l0, l1, .. } if *s == story && *path == cut.path => {
            (*l0..*l1).any(|k| para.lines.get(k).is_some_and(|l| l.start == cut.byte) && begins_row(para, k))
                && !passed_over(items, story).contains(&i)
        }
        _ => false,
    })
}

/// Whether line `k` of `para` begins its row: no line of the paragraph before it is on the row
/// (beside a floating object, on its near side), nor of the paragraph before `para`, whose mark is
/// hidden.
fn begins_row(para: &crate::ParaLayout, k: usize) -> bool {
    let Some(l) = para.lines.get(k) else { return false };
    match k.checked_sub(1) {
        Some(j) => para.lines.get(j).is_none_or(|p| p.top < l.top - 0.5),
        None => !para.shares_line(),
    }
}

/// Where the text from `cut` on starts in a layout of `story`: the top of the line holding its
/// byte, or of a paragraph after it that goes on from one before it, whose mark is hidden, when
/// that is higher: one at the cut that shows nothing has its space above it, that one doesn't.
fn cut_y(items: &[Placed], story: StoryRef, cut: &Cut) -> Option<f32> {
    let top = line_y(items, story, cut)?;
    let (last, cell) = cut.path.0.split_last()?;
    let joined = items.iter().filter_map(|it| match it {
        Placed::Lines { story: s, path, para, l0: 0, y, .. } if *s == story && para.joined => {
            path.0.split_last().filter(|(b, c)| *c == cell && *b > last).map(|_| *y)
        }
        _ => None,
    });
    Some(joined.fold(top, f32::min))
}

/// The top of the line of `story` holding `cut`'s byte.
fn line_y(items: &[Placed], story: StoryRef, cut: &Cut) -> Option<f32> {
    items.iter().find_map(|it| match it {
        Placed::Lines { story: s, path, para, l0, l1, y, .. } if *s == story && *path == cut.path => {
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

/// What fits in `across` (see [`fit_box`]), and where the text left over starts: the topmost
/// line that doesn't fit. Lines from there down are left to the next box (which goes on from
/// there, [`from_y`]) even where one fits: a shorter line in another table cell, say. Lines stay
/// as [`fit_box`] keeps them ([`LineFit`]): the box's first row stays whole, so the cut is below
/// it and each box shows some of the text.
/// Only the lines of the chain's own `story` say where that is: those of a text box in it, whose
/// paragraphs are counted in a story of their own, go with it.
fn fit_flow(items: Vec<Placed>, story: StoryRef, across: f32) -> (Vec<Placed>, Option<Cut>) {
    let mut fit = LineFit::new(across, &items);
    // The top and the start of the topmost line left over, and its run of lines in `items`.
    let mut cut: Option<(f32, Cut, usize)> = None;
    let passed = passed_over(&items, story);
    for (i, it) in items.iter().enumerate() {
        if it.turned_bounds().is_some() {
            continue;
        }
        let Placed::Lines { story: s, path, para, l0, l1, y, .. } = it else { continue };
        if *s != story {
            continue;
        }
        let end = fit.fit(story, para, (*l0, *l1), *y);
        if passed.binary_search(&i).is_ok() {
            continue;
        }
        let (Some(first), Some(l)) = (para.lines.get(*l0), para.lines.get(end).filter(|_| end < *l1)) else { continue };
        let ly = y + l.top - first.top;
        // The text left over starts the line's row: a line kept on its near side, beside a
        // floating object, is left out with it ([`lines_above`]), so it goes on from there.
        let start = row_start(para, *l0, end).unwrap_or(end);
        if cut.as_ref().is_none_or(|(cy, ..)| ly < *cy) {
            cut = Some((ly, Cut { path: path.clone(), byte: para.lines.get(start).unwrap_or(l).start }, i));
        }
    }
    let cut = cut.map(|c| shared_row_start(&items, story, c, fit.first_row()));
    let kept = fit_box(items, across);
    match cut {
        Some((top, cut)) => (lines_above(kept, top), Some(cut)),
        None => (kept, None),
    }
}

/// The runs of lines (places in `items`) of paragraphs that show nothing between two that share
/// a row, the first's mark hidden (#3986): they are placed below the row, but the text after them
/// is on it, so a box can't stop at one: the next would show that text again.
fn passed_over(items: &[Placed], story: StoryRef) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let Placed::Lines { story: s, path, para, l0: 0, y, turn: TextDirection::Horizontal, .. } = it else { continue };
        if *s != story || !para.shares_line() {
            continue;
        }
        let Some((_, _, before)) = shared_row_before(items, story, (*y, &Cut { path: path.clone(), byte: 0 }, i)) else { continue };
        out.extend((before + 1..i).filter(|&k| matches!(items.get(k), Some(Placed::Lines { story: s, .. }) if *s == story)));
    }
    out
}

/// The first line of the row line `k` of `para` is on, from line `l0` on.
fn row_start(para: &crate::ParaLayout, l0: usize, k: usize) -> Option<usize> {
    let top = para.lines.get(k)?.top;
    (l0..k).rev().take_while(|&j| para.lines.get(j).is_some_and(|p| p.top >= top - 0.5)).last()
}

/// Where the text left over at `cut` (its top, its start, and its run of lines in `items`) starts
/// when its row is one the paragraph shares with the one before, whose mark is hidden (#3986):
/// that one's text on the row is left out with it, so it goes on from there. (Going on from the
/// second paragraph lost it when the next box had no room for both on one row.) The box's first
/// row (`first_row`) stays whatever its height: what follows on it goes on alone.
fn shared_row_start(items: &[Placed], story: StoryRef, cut: (f32, Cut, usize), first_row: Option<f32>) -> (f32, Cut) {
    let (mut top, mut cut, mut at) = cut;
    loop {
        let shares = matches!(items.get(at), Some(Placed::Lines { para, l0: 0, .. }) if cut.byte == 0 && para.shares_line());
        let before = if shares { shared_row_before(items, story, (top, &cut, at)) } else { None };
        match before {
            Some((y, c, i)) if first_row.is_none_or(|f| y > f + 0.5) => (top, cut, at) = (y, c, i),
            _ => return (top, cut),
        }
    }
}

/// The row's text of the paragraph before the one at `cut`, which goes on from its last line: the
/// row's top, where that text starts, and its run of lines.
fn shared_row_before(items: &[Placed], story: StoryRef, (top, cut, at): (f32, &Cut, usize)) -> Option<(f32, Cut, usize)> {
    let (last, cell) = cut.path.0.split_last()?;
    items.get(..at)?.iter().enumerate().rev().find_map(|(i, it)| {
        let Placed::Lines { story: s, path, para, l0, l1, y, turn: TextDirection::Horizontal, .. } = it else { return None };
        if *s != story || !path.0.split_last().is_some_and(|(b, c)| c == cell && b < last) {
            return None;
        }
        let k = l1.checked_sub(1)?;
        let (first, line) = (para.lines.get(*l0)?, para.lines.get(k)?);
        let ly = y + line.top - first.top;
        // One between them that shows nothing is below the row.
        if ly > top + 0.5 || ly + line.height <= top {
            return None;
        }
        let start = para.lines.get(row_start(para, *l0, k).unwrap_or(k))?.start;
        Some((ly, Cut { path: path.clone(), byte: start }, i))
    })
}
/// `items` with the lines from `top` down left out (the next box shows them, [`from_y`]).
fn lines_above(items: Vec<Placed>, top: f32) -> Vec<Placed> {
    let lim = top - 0.5;
    items
        .into_iter()
        .filter_map(|it| match it {
            // Turned lines (a table cell's) are kept or left whole, as `fit_box` and `from_y` do.
            Placed::Lines { story, path, para, l0, l1, x, y, turn } if turn == TextDirection::Horizontal => {
                let first = para.lines.get(l0)?;
                let end = (l0..l1).find(|k| para.lines.get(*k).is_none_or(|l| y + l.top - first.top >= lim)).unwrap_or(l1);
                (end > l0).then_some(Placed::Lines { story, path, para, l0, l1: end, x, y, turn })
            }
            it => Some(it),
        })
        .collect()
}

/// What a box shows from where the box before stopped ([`go_on`]).
enum GoOn {
    /// The layout at its length from there.
    At(Vec<Placed>),
    /// The rest of a table the box before cut, then what follows it at the box's length, or the
    /// text beside a floating table that is shown already: a layout from there of its own.
    Spliced(Laid),
}

/// The text of `story` (its `blocks`) from `cut` on for a box that takes it from layout `own`.
/// `before`: the layout the box before took its text from, when it is another. A table that one
/// shows more of below the cut goes on as that one has it, with its column widths (Word keeps
/// them in the next box, whatever its width, a table sized to the box too; #4400); so does text
/// beside a floating one, whose lines the box before broke around it. `None` when `own` doesn't
/// have the text.
fn go_on(before: Option<&Laid>, own: &Laid, (story, blocks): (StoryRef, &Blocks), cut: &Cut) -> Option<GoOn> {
    let Some(from) = before else {
        return cut_y(&own.items, story, cut).map(|top| GoOn::At(from_y(own.items.clone(), top)));
    };
    let block = *cut.path.0.first()?;
    let table = |b: u32| matches!(blocks.get(b as usize).map(|b| &**b), Some(Block::Table(_)));
    let spliced = cut_y(&from.items, story, cut).and_then(|top| {
        let reach = reaches(from, story);
        let last = last_beside(&reach, table, block, top)?;
        splice_rest((from, &reach), own, story, (last, top))
    });
    if let Some(rest) = spliced {
        return Some(GoOn::Spliced(rest));
    }
    let top = cut_y(&own.items, story, cut)?;
    if !reaches(own, story).range(..block).any(|(&b, r)| table(b) && r.bottom > top + 0.5) {
        return Some(GoOn::At(from_y(own.items.clone(), top)));
    }
    // The boxes before showed all of a floating table that at this length reaches below the cut:
    // the text beside it starts higher here. The boxes after go on without it too.
    let (items, owners) = part_from(own, |b| b >= block || !table(b), top);
    Some(GoOn::Spliced(Laid { key: own.key, items, owners }))
}

/// How far down a layout one block's own cells and lines reach.
#[derive(Clone, Copy)]
struct Reach {
    top: f32,
    bottom: f32,
    /// The top of its lowest line (of its lowest run of turned ones).
    last_line: f32,
}

/// The [`Reach`] of each block of `story` in `laid`; turned lines where they are on the page, as
/// [`extent`] measures them. Text boxes in it, which can hang out of a block, don't count.
fn reaches(laid: &Laid, story: StoryRef) -> BTreeMap<u32, Reach> {
    let mut out: BTreeMap<u32, Reach> = BTreeMap::new();
    for (it, owner) in laid.items.iter().zip(&laid.owners) {
        let (top, bottom, last_line) = match it {
            Placed::Cell { story: s, rect, .. } if *s == story => (rect.y, rect.bottom(), f32::NEG_INFINITY),
            Placed::Lines { story: s, para, l0, l1, y, .. } if *s == story => match it.turned_bounds() {
                Some(r) => (r.y, r.bottom(), r.y),
                None => {
                    let (Some(first), Some(last)) = (para.lines.get(*l0), l1.checked_sub(1).and_then(|k| para.lines.get(k))) else { continue };
                    let ly = y + last.top - first.top;
                    (*y, ly + last.height, ly)
                }
            },
            _ => continue,
        };
        if !top.is_finite() || !bottom.is_finite() {
            continue;
        }
        let r = out.entry(*owner).or_insert(Reach { top, bottom, last_line });
        (r.top, r.bottom, r.last_line) = (r.top.min(top), r.bottom.max(bottom), r.last_line.max(last_line));
    }
    out
}

/// When a table (`table` says which blocks are) has text left at `top`, where a box stopped in
/// `block`: the last block that goes on with it, itself or text beside a floating one.
fn last_beside(reach: &BTreeMap<u32, Reach>, table: impl Fn(u32) -> bool, block: u32, top: f32) -> Option<u32> {
    let mut end =
        reach.range(..=block).filter(|&(&b, r)| table(b) && (b == block || r.last_line >= top - 0.5)).map(|(_, r)| r.bottom).reduce(f32::max)?;
    let mut last = block;
    for (&b, r) in reach.range(block.saturating_add(1)..) {
        if r.top >= end - 0.5 {
            break;
        }
        last = b;
        if table(b) {
            end = end.max(r.bottom);
        }
    }
    Some(last)
}

/// The items of `laid` from `top` down, moved up to start at 0 ([`from_y`]), of the blocks `keep`
/// picks, and the block each is of.
fn part_from(laid: &Laid, keep: impl Fn(u32) -> bool, top: f32) -> (Vec<Placed>, Vec<u32>) {
    let (mut items, mut owners) = (Vec::new(), Vec::new());
    let mut at = 0;
    for run in laid.owners.chunk_by(|a, b| a == b) {
        let own = laid.items.get(at..at + run.len()).unwrap_or_default();
        at += run.len();
        if let Some(&block) = run.first().filter(|&&b| keep(b)) {
            items.extend(from_y(own.to_vec(), top));
            owners.resize(items.len(), block);
        }
    }
    (items, owners)
}

/// The rest from `top` of the blocks up to `last` of `story` in `from`, the layout the box before
/// took its text from, then the blocks after them from `own`, the layout at this box's length:
/// told apart by the block each item is of, not by where it is, so a table right below keeps the
/// borders and cells it has where the one above ends. Items from `top` down, at 0.
fn splice_rest((from, reach): (&Laid, &BTreeMap<u32, Reach>), own: &Laid, story: StoryRef, (last, top): (u32, f32)) -> Option<Laid> {
    let bottom = |r: &BTreeMap<u32, Reach>| r.range(..=last).map(|(_, r)| r.bottom).reduce(f32::max);
    let own_reach = reaches(own, story);
    let rest = (bottom(reach)? - top).max(0.0);
    // What follows starts below it all, also when at this length it starts beside a floating table.
    let next = own_reach.range(last.saturating_add(1)..).map(|(_, r)| r.top).reduce(f32::min);
    let own_end = next.map_or(bottom(&own_reach)?, |n| n.min(bottom(&own_reach).unwrap_or(n)));
    let (mut items, mut owners) = part_from(from, |b| b <= last, top);
    let (after, after_owners) = part_from(own, |b| b > last, own_end - rest);
    items.extend(after);
    owners.extend(after_owners);
    Some(Laid { key: own.key, items, owners })
}
