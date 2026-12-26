use super::cache::{Key, LayoutCache, Totals, has_page_fields, has_total_fields, hash_of};
use super::floats::{EarlyFloats, WrapArea};
use super::headers::HfLinks;
use super::placed::Placed;
use super::{
    Anchor, Arc, Block, CharProps, Counters, DocLayout, Document, FieldCtx, Float, HashMap, HashSet, HideDeleted, InlineObject, LayoutOptions, Level,
    ParaLayout, Paragraph, Rect, SectionProps, StoryRef, ViewMode, Wrap, contour, math, para, styleref, textbox,
};

/// The character style Word formats line numbers with: `w:styleId="LineNumber"` in English
/// Word; other languages localise the id (German `Zeilennummer`) but keep the built-in name.
const LINE_NUMBER_STYLE: &str = "LineNumber";
const LINE_NUMBER_STYLE_NAME: &str = "line number";

/// The page-field state a page-dependent layout depends on ([`FieldCtx::page_key`]).
pub(crate) type PageKey = (u32, u32, u32, u32, u64, wordcraft_doc::section::NumFormat);

/// A layout pass: finished, or to be done again with the page totals it found, or with the
/// floats placed above their anchors it found ([`EarlyFloats`]).
pub(crate) enum Pass {
    Done(DocLayout),
    Again(Totals),
    Rewrap(EarlyFloats),
}

/// Walk state while paginating.
pub(crate) struct Ctx<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) numbering: wordcraft_doc::numbering::NumberingIndex<'a>,
    pub(crate) cache: &'a mut LayoutCache,
    pub(crate) opts: &'a LayoutOptions,
    pub(crate) counters: Counters,
    /// The body block that starts the latest keep-with-next chain, with the list counters as
    /// they stood before it was counted: measuring the chain again from its start gives its
    /// paragraphs the labels they were placed with (#6593).
    pub(crate) chain_start: Option<(usize, Counters)>,
    /// The room the table ending that chain needs to start, measured once for all its paragraphs:
    /// the table's block, the width, the look-ahead's list counters, and the equation count and
    /// page-field state it was measured with, and the room.
    pub(crate) chain_table: Option<(usize, u32, Counters, (u32, PageKey), f32)>,
    /// List `num` ids touched while laying out a turned cell, to keep only their counter state.
    pub(crate) num_log: Option<Vec<u32>>,
    pub(crate) fields: FieldCtx,
    pub(crate) notes_hash: u64,
    pub(crate) numbers: HashMap<u32, Arc<ParaLayout>>,
    /// Automatic equation numbers so far.
    pub(crate) eq_count: u32,
    /// Bounds laying out text boxes inside text boxes, for the whole layout.
    pub(crate) boxes: wordcraft_doc::BoxBudget,
    /// Linked text boxes (Create Link).
    pub(crate) chains: textbox::Chains,
    /// The current section's document grid (body text only: none for headers and footers).
    pub(crate) grid: para::Grid,
    /// Whether tracked deletions are left out in the story being laid out
    /// ([`LayoutOptions::hides_deleted`]): the body's, or the story of the [`layout_box`] at work.
    pub(crate) hide_deleted: HideDeleted,
    /// Whether body text (or its notes) laid out so far shows a page total (`NUMPAGES`,
    /// `SECTIONPAGES`), which is only known once the whole body is paginated.
    pub(crate) uses_totals: bool,
    /// Whether to note `uses_totals` now (off while laying out headers and footers).
    pub(crate) track_totals: bool,
    /// The width a top-level table's percentage width is a share of, when it isn't the box's:
    /// an inherited header or footer's tables follow the section that defines it.
    pub(crate) pct_base: Option<f32>,
    /// Empty body paragraphs with hidden marks or continuous section breaks, in order:
    /// they take no room (see [`place_para`]).
    pub(crate) quiet_marks: Vec<usize>,
    /// The paragraph being laid out as going on from the line of the one before, whose mark is
    /// hidden: its list number is counted but not drawn (#3986).
    pub(crate) joined: Option<Joining>,
    /// Empty paragraphs closing a continuous section right after another section's mark, in
    /// order: each takes its line while it fits, then stays at the page's bottom (#3907).
    pub(crate) stacked_marks: Vec<usize>,
    /// Whether even pages are mirrored (mirrored margins, on pages): see [`mirror_even_pages`].
    pub(crate) mirror: bool,
    /// Cache-key hashes of the table-style text formatting cells were laid out with
    /// ([`Ctx::table_key`]).
    pub(crate) table_keys: Vec<(para::CellText, u64)>,
    /// While a header or footer with tables is laid out: its page, for floats in its cells placed
    /// on the page (see [`with_pin`]).
    pub(crate) pin: Option<Pin>,
    pub(crate) footer_wraps: HashMap<(usize, u32, bool), Vec<WrapArea>>,
    pub(crate) header_tables: HashMap<(usize, u32, bool), Vec<Rect>>,
    /// Heights of text boxes that resize to fit their text, by story, width and page fields,
    /// worked out once per matching layout context ([`textbox::fitted_height`]).
    pub(crate) fitted: Journaled<(u32, u32, (u32, u32, u32, u32, u64, wordcraft_doc::section::NumFormat)), Option<f32>>,
    /// Each body float's latest placement: on which page and with what wrap area, when it is
    /// above its anchor paragraph with text before it ([`EarlyFloats`]).
    pub(crate) floats_above: HashMap<(usize, usize), Option<(usize, WrapArea)>>,
    /// The document's sections with their headers and footers linked ([`HfLinks`]).
    pub(crate) hf: Arc<HfLinks<'a>>,
    /// Pictures' transparency, decoded for Tight and Through wrapping ([`Ctx::wrap_outline`]).
    pub(crate) alphas: contour::Alphas,
    /// Items re-placed as repeated table header rows so far, in the whole layout (see
    /// [`MAX_HEADER_ITEMS`]).
    pub(crate) header_repeats: usize,
    /// While a table is laid out: the column widths autofit gave the tables in it (and it), so a
    /// table measured or laid out again from the same widths isn't fitted again
    /// ([`crate::table::FittedColumns`]).
    pub(crate) fitted_columns: Option<crate::table::FittedColumns>,
    /// The text boxes shown while turned table cells are laid out, to show them again when a
    /// cell is laid out again ([`textbox::Takes`]).
    pub(crate) takes: textbox::Takes,
}

/// A map that keeps the order its keys were added in, so that the keys added since a point can
/// be taken out again ([`Ctx::measure`]).
pub(crate) struct Journaled<K, V> {
    map: HashMap<K, V>,
    added: Vec<K>,
}

impl<K, V> Default for Journaled<K, V> {
    fn default() -> Self {
        Journaled { map: HashMap::new(), added: Vec::new() }
    }
}

impl<K: std::hash::Hash + Eq + Clone, V> Journaled<K, V> {
    pub(crate) fn get(&self, k: &K) -> Option<&V> {
        self.map.get(k)
    }

    pub(crate) fn contains_key(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    /// Add `v` under `k` (a key not there yet).
    pub(crate) fn insert(&mut self, k: K, v: V) {
        if self.map.insert(k.clone(), v).is_none() {
            self.added.push(k);
        }
    }

    /// Where the keys added from now on start, for [`Journaled::rollback`].
    pub(crate) fn mark(&self) -> usize {
        self.added.len()
    }

    /// Take out the keys added since `mark`.
    pub(crate) fn rollback(&mut self, mark: usize) {
        for k in self.added.drain(mark.min(self.added.len())..) {
            self.map.remove(&k);
        }
    }
}

/// What laying something out changes in the state the layout kept carries on with: list numbers,
/// the equation count, the text-box budget, linked boxes' chains split, the heights of text boxes
/// that resize to fit their text, and a header's floats placed on the page. Taken before a layout
/// made only to measure and put back after it ([`Ctx::measure`]), so the layout kept counts,
/// splits, sizes and places everything itself, once, in its own state.
pub(crate) struct Retained {
    counters: Counters,
    eq_count: u32,
    boxes: wordcraft_doc::BoxBudget,
    splits: usize,
    fitted: usize,
    pin: Option<(usize, usize, HashSet<(Vec<u32>, usize)>)>,
}
/// A paragraph going on from the line of the one before, whose mark is hidden (#3986): a copy of
/// the document's, which keeps its revision, given the space before that puts its text on that
/// line's baseline.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Joining {
    /// The paragraph's revision.
    pub(crate) rev: u64,
    /// The space before the copy is given.
    before: f32,
    /// Whether it still shares that line: not once its first line has moved on to the next
    /// column or page, where it is laid out as on its own (the copy's space before kept).
    pub(crate) shares: bool,
}

impl Joining {
    pub(crate) fn new(rev: u64, before: f32) -> Self {
        Joining { rev, before, shares: true }
    }

    /// What tells the copy's layouts apart from each other and from the paragraph's own.
    fn key(self) -> (u32, bool) {
        (self.before.to_bits(), self.shares)
    }
}

struct ParaEnvInput<'a> {
    width: f32,
    label: Option<(String, Level)>,
    table: Option<&'a para::CellText>,
    exclusions: &'a [para::Exclusion],
    space_before: f32,
    eq_number: u32,
    typing_word: Option<(usize, usize)>,
    fitted: &'a [(usize, f32)],
    joined: bool,
}

/// The flow's wrap context for a paragraph's layout, as its cache key needs it: the areas text
/// flows around (relative to its first line) and the space before it the flow laid out, which
/// reaches up to them (see [`para::ParaEnv::space_before`]).
struct WrapAreas<'a> {
    exclusions: &'a [para::Exclusion],
    space_before: f32,
}

/// A header or footer (`story`) laid out for page `number` of a section (`sect`, `mirror`): its
/// table cells' floats placed on the page rather than in their cell ([`Float::outside_cell`],
/// Word's picture watermark in a header that starts with a table), drawn behind the header's
/// text (`behind`) or in front, in page coordinates. Once each (`seen`): a cell may be laid out
/// more than once.
pub(crate) struct Pin {
    pub(crate) story: StoryRef,
    pub(crate) sect: SectionProps,
    /// Rendered body top and bottom for header Margin anchors; absent in footers and height probes.
    pub(crate) margin_area: Option<(f32, f32)>,
    pub(crate) number: u32,
    pub(crate) mirror: bool,
    pub(crate) behind: Vec<Placed>,
    pub(crate) front: Vec<Placed>,
    pub(crate) seen: HashSet<(Vec<u32>, usize)>,
}

/// Whether a float's position on both axes is measured on the page (from its edges or margins),
/// not from its column, paragraph, character or line: one that can be placed on the page from
/// anywhere.
pub(crate) fn page_anchored(f: &Float) -> bool {
    use Anchor::*;
    matches!(f.h_rel, Page | Margin | LeftMargin | RightMargin | InsideMargin | OutsideMargin)
        && matches!(f.v_rel, Page | Margin | TopMargin | BottomMargin | InsideMargin | OutsideMargin)
}

/// Run `f`, a layout of header or footer `id` for page `number` of `sect`, with the floats in its
/// table cells that are placed on the page put there (see [`Pin`]). Returns `f`'s result and those
/// floats' items, in page coordinates: behind the header's text, and in front.
pub(crate) fn with_pin<T>(
    ctx: &mut Ctx,
    id: u32,
    sect: &SectionProps,
    number: u32,
    margin_area: Option<(f32, f32)>,
    f: impl FnOnce(&mut Ctx) -> T,
) -> (T, Vec<Placed>, Vec<Placed>) {
    let tables = ctx.doc.parts.get(&id).is_some_and(|p| p.blocks.iter().any(|b| matches!(**b, Block::Table(_))));
    if !tables {
        return (f(ctx), Vec::new(), Vec::new());
    }
    let pin = Pin {
        story: StoryRef::Part(id),
        sect: sect.clone(),
        margin_area,
        number,
        mirror: ctx.mirror,
        behind: Vec::new(),
        front: Vec::new(),
        seen: HashSet::new(),
    };
    let outer = ctx.pin.replace(pin);
    let out = f(ctx);
    let pin = std::mem::replace(&mut ctx.pin, outer);
    let (behind, front) = pin.map(|p| (p.behind, p.front)).unwrap_or_default();
    (out, behind, front)
}

/// Picture outlines by media name, bytes (address and length) and crop ([`LayoutCache`]), each
/// with a weak reference to those bytes. The cache outlives the documents it is used with, and
/// an address names the same bytes only while their allocation lives: the weak reference keeps
/// it (not the bytes in it), so a picture loaded later can't be given a freed picture's address
/// and length and be taken for it.
///
/// Each also holds the pixels its picture took of a layout's decoding budget, which a layout
/// finding the entry charges as if it had decoded the picture ([`contour::Alphas::charge`]).
pub(crate) type Outlines = HashMap<(String, usize, usize, [u32; 4]), (std::sync::Weak<Vec<u8>>, Option<Arc<Vec<(f32, f32)>>>, u64)>;

/// Picture `bytes`'s outline within `crop`, kept in `outlines` under `key`. One refused for this
/// layout's decoding budget wraps as its rectangle and isn't kept: a later layout may decode it.
/// One kept from before is charged to the budget as if decoded now.
pub(crate) fn picture_outline(
    outlines: &mut Outlines,
    alphas: &mut contour::Alphas,
    key: (String, usize, usize, [u32; 4]),
    bytes: &Arc<Vec<u8>>,
    crop: [f32; 4],
) -> Option<Arc<Vec<(f32, f32)>>> {
    if let Some((_, o, cost)) = outlines.get(&key) {
        // Kept from an earlier layout, but it still costs this one's budget: the same pictures
        // get outlines whatever the cache holds.
        alphas.charge(bytes, *cost).ok()?;
        return o.clone();
    }
    let outline = alphas.outline(bytes, crop).ok()?.map(Arc::new);
    if outlines.len() >= 256 {
        outlines.clear();
    }
    outlines.insert(key, (Arc::downgrade(bytes), outline.clone(), alphas.cost(bytes)));
    outline
}

impl Ctx<'_> {
    /// A paragraph's resolved properties with its spacing in lines turned into points as layout
    /// places it: a line is the section's line pitch when it has a line grid, else 12 pt.
    pub(crate) fn resolve_spaced(&self, props: &wordcraft_doc::props::ParaProps) -> wordcraft_doc::resolve::ResolvedPara {
        let mut rp = self.doc.styles.resolve_para(props);
        if rp.space_lines.iter().any(|l| *l != 0.0) {
            rp.set_line_unit(self.grid.line.unwrap_or(wordcraft_doc::resolve::LINE_UNIT));
        }
        rp
    }

    /// The outline Tight and Through wrapping follow around `o` drawn in a frame of `size` (see
    /// [`contour::wrap_outline`]); pictures' are worked out once per picture and crop.
    pub(crate) fn wrap_outline(&mut self, o: &InlineObject, size: (f32, f32)) -> Option<Arc<Vec<(f32, f32)>>> {
        let (doc, cache, alphas) = (self.doc, &mut *self.cache, &mut self.alphas);
        contour::wrap_outline(o, size, |media, crop| {
            let bytes = doc.media.get(media)?;
            let key = (media.to_string(), Arc::as_ptr(bytes) as usize, bytes.len(), crop.map(f32::to_bits));
            picture_outline(&mut cache.outlines, alphas, key, bytes, crop)
        })
    }

    /// A laid-out line number (cached).
    pub(crate) fn number_para(&mut self, n: u32) -> Arc<ParaLayout> {
        if let Some(p) = self.numbers.get(&n) {
            return p.clone();
        }
        // Word formats line numbers with the "Line Number" character style over the document's
        // defaults (measured in Word for Mac: Aptos 12 pt black in a document whose defaults are
        // Aptos 12 pt), not in a fixed small grey.
        let styles = &self.doc.styles;
        let style = styles
            .get(LINE_NUMBER_STYLE)
            .or_else(|| styles.find(LINE_NUMBER_STYLE_NAME).filter(|s| s.kind == wordcraft_doc::StyleKind::Character))
            .map(|s| s.id.clone());
        let mut p = Paragraph::with_text(&n.to_string(), CharProps { style, ..Default::default() });
        p.props.space_after = Some(0.0);
        p.props.space_before = Some(0.0);
        (p.props.space_before_lines, p.props.space_after_lines) = (Some(0.0), Some(0.0));
        let env = para::ParaEnv {
            doc: self.doc,
            width: 60.0,
            label: None,
            fields: &self.fields,
            show_hidden: false,
            field_codes: false,
            hide_deleted: Default::default(),
            table: None,
            proofing: None,
            typing_word: None,
            numeral: self.opts.numeral,
            exclusions: &[],
            space_before: 0.0,
            eq_number: 0,
            read_line_spacing: None,
            grid: para::Grid::default(),
            fit_objects: false,
            fitted: &[],
            joined: false,
        };
        let pl = Arc::new(para::layout_para(&p, &env));
        self.numbers.insert(n, pl.clone());
        pl
    }

    /// Whether `p` is laid out going on from the line of the paragraph before, sharing it (#3986).
    fn shares_line(&self, p: &Paragraph) -> bool {
        self.joined.is_some_and(|j| j.rev == p.rev && j.shares)
    }

    /// Whether `p`'s paragraph mark is hidden, with hidden text not shown: Word then shows the
    /// paragraph on one line with the next one (#3986). A section's closing mark never joins.
    pub(crate) fn mark_hidden(&self, p: &Paragraph, table_chr: Option<&CharProps>) -> bool {
        !self.opts.show_hidden && p.section.is_none() && self.doc.styles.resolve_char_in(p.props.style.as_deref(), table_chr, &p.mark).hidden
    }

    /// Whether `p` shows none of its text (it has none, or all of it is hidden and not shown).
    pub(crate) fn text_hidden(&self, p: &Paragraph, table_chr: Option<&CharProps>) -> bool {
        p.text.is_empty()
            || (!self.opts.show_hidden
                && p.runs.iter().all(|r| r.len == 0 || self.doc.styles.resolve_char_in(p.props.style.as_deref(), table_chr, &r.props).hidden))
    }

    /// The list label of `p`, advancing the list counters: call it once per paragraph, in
    /// document order (only for paragraphs that will show).
    /// Whether `p` gets a list label ([`Ctx::next_label`] is `Some`), without counting it.
    pub(crate) fn has_label(&self, p: &Paragraph) -> bool {
        p.props
            .numbering
            .or_else(|| self.doc.styles.resolve_para(&p.props).numbering)
            .filter(|n| n.num != 0)
            .is_some_and(|n| self.numbering.shows_label(n.num, n.level))
    }
    pub(crate) fn next_label(&mut self, p: &Paragraph) -> Option<(String, Level)> {
        let n = p.props.numbering.or_else(|| self.doc.styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0)?;
        if let Some(log) = &mut self.num_log
            && !log.contains(&n.num)
        {
            log.push(n.num);
        }
        self.counters.next_label_indexed(&self.numbering, n.num, n.level)
    }

    /// Lay out `p` with its already counted `label`, so laying a paragraph out again (around
    /// floating objects, or after it moved) doesn't advance the list counters twice.
    /// `space_before` is the space before `p` that the flow laid out above it ([`para::ParaEnv`]).
    pub(crate) fn para_labelled(
        &mut self,
        p: &Paragraph,
        width: f32,
        table: Option<&para::CellText>,
        exclusions: &[para::Exclusion],
        space_before: f32,
        label: Option<(String, Level)>,
    ) -> Arc<ParaLayout> {
        let fitted = self.fitted_boxes(p);
        let (key, eq_number) = self.para_key(p, width, table, WrapAreas { exclusions, space_before }, label.as_ref(), &fitted);
        self.cache.used.insert(key.clone());
        if let Some(pl) = self.cache.paras.get(&key) {
            self.cache.hits += 1;
            return pl.clone();
        }
        self.cache.misses += 1;
        let typing = key.typing;
        let pl = Arc::new(para::layout_para(
            p,
            &self.para_env(ParaEnvInput {
                width,
                label,
                table,
                exclusions,
                space_before,
                eq_number,
                typing_word: typing,
                fitted: &fitted,
                joined: self.shares_line(p),
            }),
        ));
        self.cache.paras.insert(key, pl.clone());
        pl
    }

    /// `p` laid out on its own, as the paragraph after a kept one is measured before it is placed
    /// (no wrap areas, typed word or resized text boxes), through the cache when
    /// [`Ctx::para_labelled`] would lay it out with those same inputs: it is then not laid out a
    /// second time when it is placed. Counts nothing (list labels, equation numbers, page totals).
    /// `None` when the inputs differ.
    pub(crate) fn para_ahead(&mut self, p: &Paragraph, width: f32, label: Option<(String, Level)>) -> Option<Arc<ParaLayout>> {
        let resized = p
            .objects
            .iter()
            .any(|o| matches!(o, InlineObject::Shape { story: Some(_), float, .. } if float.wrap == Wrap::Inline && float.rot == 0.0));
        if self.boxes.inside() || resized || self.hide_deleted != self.opts.hides_deleted(StoryRef::Body) {
            return None;
        }
        let kept = (self.eq_count, self.uses_totals);
        let (key, eq_number) = self.para_key(p, width, None, WrapAreas { exclusions: &[], space_before: 0.0 }, label.as_ref(), &[]);
        (self.eq_count, self.uses_totals) = kept;
        if key.typing.is_some() {
            return None;
        }
        self.cache.used.insert(key.clone());
        if let Some(pl) = self.cache.paras.get(&key) {
            self.cache.hits += 1;
            return Some(pl.clone());
        }
        self.cache.misses += 1;
        let pl = Arc::new(para::layout_para(
            p,
            &self.para_env(ParaEnvInput {
                width,
                label,
                table: None,
                exclusions: &[],
                space_before: 0.0,
                eq_number,
                typing_word: None,
                fitted: &[],
                joined: self.shares_line(p),
            }),
        ));
        self.cache.paras.insert(key, pl.clone());
        Some(pl)
    }

    /// What `measure` reads from `p` laid out as [`Ctx::para_labelled`] would, remembering only
    /// the result: a table's columns measure every cell once at an unbounded width, and keeping
    /// those layouts would double what a long table holds (and walk them all again on each pass).
    pub(crate) fn para_measured(
        &mut self,
        p: &Paragraph,
        width: f32,
        table: Option<&para::CellText>,
        label: Option<(String, Level)>,
        measure: impl FnOnce(&ParaLayout) -> (f32, f32),
    ) -> (f32, f32) {
        let fitted = self.fitted_boxes(p);
        let (key, eq_number) = self.para_key(p, width, table, WrapAreas { exclusions: &[], space_before: 0.0 }, label.as_ref(), &fitted);
        self.cache.used.insert(key.clone());
        if let Some(m) = self.cache.measures.get(&key) {
            self.cache.hits += 1;
            return *m;
        }
        self.cache.misses += 1;
        let typing = key.typing;
        let m = measure(&para::layout_para(
            p,
            &self.para_env(ParaEnvInput {
                width,
                label,
                table,
                exclusions: &[],
                space_before: 0.0,
                eq_number,
                typing_word: typing,
                fitted: &fitted,
                joined: self.shares_line(p),
            }),
        ));
        self.cache.measures.insert(key, m);
        m
    }

    /// The heights of `p`'s inline text boxes that resize to fit their text, by object index
    /// ([`para::ParaEnv::fitted`]).
    fn fitted_boxes(&mut self, p: &Paragraph) -> Vec<(usize, f32)> {
        let mut out = Vec::new();
        for (k, o) in p.objects.iter().enumerate() {
            let InlineObject::Shape { story: Some(id), w, float, .. } = o else { continue };
            if float.wrap != Wrap::Inline || float.rot != 0.0 {
                continue;
            }
            if let Some(h) = self.fitted_height(*id, *w) {
                out.push((k, h));
            }
        }
        out
    }

    /// The state the layout carries on with, to go back to with [`Ctx::rewind`]; `measuring`
    /// marks the layouts until then as ones that only measure ([`wordcraft_doc::BoxBudget`]).
    pub(crate) fn retained(&mut self, measuring: bool) -> Retained {
        Retained {
            counters: self.counters.clone(),
            eq_count: self.eq_count,
            boxes: if measuring { self.boxes.start_measuring() } else { self.boxes.clone() },
            splits: self.chains.mark(),
            fitted: self.fitted.mark(),
            pin: self.pin.as_ref().map(|p| (p.behind.len(), p.front.len(), p.seen.clone())),
        }
    }

    /// Go back to `r` ([`Ctx::retained`]): what was counted, split, sized and placed since is
    /// forgotten (the text-box work done stays counted).
    pub(crate) fn rewind(&mut self, r: Retained) {
        (self.counters, self.eq_count) = (r.counters, r.eq_count);
        self.boxes.restore(r.boxes);
        self.chains.rollback(r.splits);
        self.fitted.rollback(r.fitted);
        if let (Some(p), Some((behind, front, seen))) = (self.pin.as_mut(), r.pin) {
            p.behind.truncate(behind);
            p.front.truncate(front);
            p.seen = seen;
        }
    }

    /// Keep what was laid out since `r` ([`Ctx::retained`] made measuring): the layouts after it
    /// are only no longer ones that measure.
    pub(crate) fn keep(&mut self, r: Retained) {
        self.boxes.stop_measuring(&r.boxes);
    }

    /// Run `f` as a layout made only to measure: the state the layout kept carries on with is
    /// left as it was ([`Retained`]).
    pub(crate) fn measure<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let r = self.retained(true);
        let out = f(self);
        self.rewind(r);
        out
    }
    /// The height of text box `id`, `w` wide, when it resizes to fit its text (once per layout).
    fn fitted_height(&mut self, id: u32, w: f32) -> Option<f32> {
        let key = (id, w.to_bits(), self.fields.page_key());
        if let Some(h) = self.fitted.get(&key) {
            return *h;
        }
        let h = textbox::fitted_height(self, id, w);
        self.fitted.insert(key, h);
        h
    }

    /// The height floating object `o`, `w` wide and `h` tall, takes: a text box that resizes to
    /// fit its text is as tall as its text, anything else its own height.
    pub(crate) fn float_height(&mut self, o: &InlineObject, w: f32, h: f32) -> f32 {
        match o {
            InlineObject::Shape { story: Some(id), .. } => self.fitted_height(*id, w).unwrap_or(h),
            _ => h,
        }
    }

    /// The cache key of `p` laid out with these inputs, and its first automatic equation number
    /// (advancing the count past its equations).
    fn para_key(
        &mut self,
        p: &Paragraph,
        width: f32,
        table: Option<&para::CellText>,
        wrap: WrapAreas<'_>,
        label: Option<&(String, Level)>,
        fitted: &[(usize, f32)],
    ) -> (Key, u32) {
        let WrapAreas { exclusions, space_before } = wrap;
        let page = if has_page_fields(p) { Some(self.fields.page_key()) } else { None };
        if self.track_totals && !self.uses_totals && has_total_fields(p) {
            self.uses_totals = true;
        }
        // Automatic equation numbers count through the document.
        let eq_here: u32 = p
            .objects
            .iter()
            .map(|o| match o {
                InlineObject::Equation { math, display, .. } => math::auto_numbers(math, *display),
                _ => 0,
            })
            .sum();
        let eq_number = self.eq_count;
        self.eq_count = self.eq_count.saturating_add(eq_here);
        let key = Key {
            rev: p.rev,
            width: width.to_bits(),
            label: label.map(|(t, l)| format!("{t}|{}|{}|{:?}|{:?}|{:?}|{:?}", l.indent, l.hanging, l.suffix, l.align, l.tab, l.chr)),
            page_from: if page.is_some() && !self.fields.page_from.is_empty() { hash_of(&self.fields.page_from) } else { 0 },
            page,
            table: table.map(|t| self.table_key(t)).unwrap_or(0),
            notes: if p.objects.iter().any(|o| matches!(o, InlineObject::NoteRef { .. })) { self.notes_hash } else { 0 },
            excl: if exclusions.is_empty() { 0 } else { hash_of(&format!("{exclusions:?}")) },
            space_before: space_before.to_bits(),
            eq: if eq_here > 0 { eq_number } else { 0 },
            read_spacing: if self.opts.view == ViewMode::Read { self.opts.read_line_spacing.map(f32::to_bits) } else { None },
            grid: self.grid.key(),
            fit: self.fit_inline_objects(),
            fitted: if fitted.is_empty() { 0 } else { hash_of(&format!("{fitted:?}")) },
            hide_deleted: self.hide_deleted,
            section_end: p.section.is_some(),
            sref: if self.fields.styleref.is_some() && styleref::has_styleref(p) { self.fields.styleref_key(p) } else { 0 },
            typing: self.opts.typing_word.filter(|t| t.rev == p.rev).map(|t| (t.start, t.end)),
            joined: self.joined.filter(|j| j.rev == p.rev).map(Joining::key),
        };
        (key, eq_number)
    }

    /// The cache-key hash of a cell's table-style text formatting. Hashing it means formatting it
    /// as text, which a long table would otherwise do for each of its paragraphs on every pass; a
    /// document's tables only give their text a few different formats.
    fn table_key(&mut self, t: &para::CellText) -> u64 {
        if let Some((_, h)) = self.table_keys.iter().find(|(c, _)| c == t) {
            return *h;
        }
        let h = hash_of(&format!("{t:?}"));
        if self.table_keys.len() >= 64 {
            self.table_keys.clear();
        }
        self.table_keys.push((t.clone(), h));
        h
    }

    fn para_env<'b>(&'b self, input: ParaEnvInput<'b>) -> para::ParaEnv<'b> {
        let ParaEnvInput { width, label, table, exclusions, space_before, eq_number, typing_word, fitted, joined } = input;
        para::ParaEnv {
            doc: self.doc,
            width,
            label,
            fields: &self.fields,
            show_hidden: self.opts.show_hidden,
            field_codes: self.opts.field_codes,
            hide_deleted: self.hide_deleted,
            table,
            proofing: self.opts.proofing.then_some(self.opts.proof),
            typing_word,
            numeral: self.opts.numeral,
            exclusions,
            space_before,
            eq_number,
            read_line_spacing: if self.opts.view == ViewMode::Read { self.opts.read_line_spacing } else { None },
            grid: self.grid,
            fit_objects: self.fit_inline_objects(),
            fitted,
            joined,
        }
    }

    /// Text boxes and reading columns fit oversized inline drawings to their available width.
    /// Keep the same choice in the paragraph cache key and layout environment.
    fn fit_inline_objects(&self) -> bool {
        self.boxes.inside() || self.opts.view == ViewMode::Read
    }
}

/// Lay out with percentage-width tables sized by `base` (see [`HfLinks::defining_width`]).
pub(crate) fn with_pct_base<T>(ctx: &mut Ctx, base: Option<f32>, f: impl FnOnce(&mut Ctx) -> T) -> T {
    let before = std::mem::replace(&mut ctx.pct_base, base);
    let out = f(ctx);
    ctx.pct_base = before;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::para::{Float, ShapeKind, Wrap};
    use wordcraft_doc::{PartKind, TextBody, para_block};

    #[test]
    fn fitted_text_box_cache_separates_page_field_contexts() {
        let mut doc = Document::from_text("Parent");
        let mut story_para = Paragraph::new();
        story_para
            .insert_object(
                0,
                InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() },
                &Default::default(),
            )
            .unwrap();
        let id = doc.add_part(PartKind::TextBox, vec![para_block(story_para)]);
        if let Some(part) = doc.parts.get_mut(&id) {
            part.body = TextBody { auto_fit: true, ..Default::default() };
        }
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: 100.0,
                h: 20.0,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: Float { wrap: Wrap::Inline, ..Default::default() },
                story: Some(id),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            },
            &Default::default(),
        )
        .unwrap();
        let opts = LayoutOptions::default();
        let mut cache = LayoutCache::new();
        let mut ctx = Ctx {
            doc: &doc,
            numbering: wordcraft_doc::numbering::NumberingIndex::new(&doc.numbering),
            cache: &mut cache,
            opts: &opts,
            counters: Default::default(),
            chain_start: None,
            chain_table: None,
            num_log: None,
            fields: FieldCtx::default(),
            notes_hash: 0,
            numbers: Default::default(),
            eq_count: 0,
            boxes: Default::default(),
            chains: Default::default(),
            grid: Default::default(),
            hide_deleted: opts.hides_deleted(StoryRef::Body),
            uses_totals: false,
            track_totals: false,
            pct_base: None,
            quiet_marks: Vec::new(),
            joined: None,
            stacked_marks: Vec::new(),
            mirror: false,
            table_keys: Vec::new(),
            pin: None,
            footer_wraps: Default::default(),
            header_tables: Default::default(),
            fitted: Default::default(),
            floats_above: Default::default(),
            hf: Arc::new(HfLinks::new(doc.sections())),
            alphas: Default::default(),
            header_repeats: 0,
            fitted_columns: None,
            takes: Default::default(),
        };

        ctx.fitted_boxes(&p);
        assert_eq!(ctx.fitted.len(), 1);
        ctx.fields.page_format = wordcraft_doc::section::NumFormat::CardinalText;
        ctx.fitted_boxes(&p);
        assert_eq!(ctx.fitted.len(), 2, "the same box with a different PAGE format needs its own height");
        ctx.fitted_boxes(&p);
        assert_eq!(ctx.fitted.len(), 2, "matching field context reuses the fitted height");
    }
}
