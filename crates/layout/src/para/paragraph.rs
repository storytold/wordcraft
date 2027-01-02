use super::bidi::{Dir, bidi_levels, visual_order};
use super::builder::{Builder, left_out, overstrike};
use super::chars::caps_char;
use super::grid::{auto_space, snap_chars};
use super::justify::hyphenation_points;
use super::lines::break_lines;
use super::model::{ClKind, Cluster, Enclosed, Glyph, Label, LabelRun, ParaEnv, RubyLayout, StyleRun, undrawable_bullet};
use super::proof::{ProofRun, is_list_item, proof_issues};
use wordcraft_fonts::ShapeContext;

use super::{
    Arc, COLUMN_BREAK, CharProps, Document, FIELD_SHADING, InlineObject, LINE_BREAK, NoteKind, OBJ, PAGE_BREAK, PTabAlign, PTabBase, ParaLayout,
    Paragraph, ResolvedChar, ResolvedPara, TabLeader, field_code_text, field_text_on, reference_link,
};

/// A run's formatting resolved in the paragraph's style and table.
struct Resolver<'a> {
    doc: &'a Document,
    style: Option<&'a str>,
    table: Option<&'a CharProps>,
}

impl Resolver<'_> {
    fn char(&self, c: &CharProps) -> Arc<ResolvedChar> {
        Arc::new(self.doc.styles.resolve_char_in(self.style, self.table, c))
    }
}

/// What is the same all through laying a paragraph out.
struct Cx<'a> {
    p: &'a Paragraph,
    env: &'a ParaEnv<'a>,
    rp: &'a ResolvedPara,
    res: Resolver<'a>,
    math_props: wordcraft_doc::math::MathProps,
    /// The first character, if it is to be a drop cap.
    drop_first: Option<char>,
    /// The text on the page, when its letters can join across runs (see [`shown_text`]).
    shown: Option<String>,
}

/// Where a cluster for an object or a break goes in the paragraph: its text, style and first glyph.
#[derive(Clone, Copy)]
struct Slot {
    start: usize,
    end: usize,
    style: u32,
    g: u32,
}

impl Slot {
    fn cluster(self, kind: ClKind, adv: f32, (obj_h, obj_d): (f32, f32)) -> Cluster {
        Cluster {
            start: self.start,
            end: self.end,
            adv,
            kind,
            style: self.style,
            g0: self.g,
            g1: self.g,
            break_after: false,
            obj_h,
            obj_d,
            run_h: 0.0,
            dot: false,
            kern: 0.0,
            font_notice: 0,
        }
    }
}

/// The paragraph as shaped so far, with what the layout takes from its contents.
struct Shaped<'a> {
    b: Builder<'a>,
    has_page_fields: bool,
    notes: Vec<(usize, u32)>,
    obj_index: usize,
    drop_cap: Option<(usize, u8, f32)>,
    drop_cap_w: f32,
    maths: Vec<(usize, Arc<crate::math::MathLayout>)>,
    check_boxes: Vec<usize>,
    text_objects: Vec<usize>,
    enclosures: Vec<(usize, Enclosed)>,
    rubies: Vec<RubyLayout>,
    displays: Vec<(usize, wordcraft_doc::math::MathJc)>,
    ptabs: Vec<(usize, PTabAlign, PTabBase, TabLeader)>,
    eq_counter: u32,
    /// The byte ranges of runs left out of the layout, in order, adjacent runs merged.
    left: Vec<std::ops::Range<usize>>,
    /// The byte ranges of objects with nothing to show (bookmarks, comment anchors), in order.
    bare: Vec<std::ops::Range<usize>>,
    /// Each run's proofing language and whether it is checked (spelling, grammar, hyphenation).
    runs: Vec<ProofRun>,
    /// How far into the shown text ([`Cx::shown`]) the runs so far have come.
    shown_at: usize,
    /// Where in the shown text a letter's context may begin: past the drop cap, once one is drawn.
    shown_floor: usize,
}

fn is_special(c: char) -> bool {
    matches!(c, '\t' | LINE_BREAK | PAGE_BREAK | COLUMN_BREAK | OBJ | '\r')
}

/// The paragraph's formatting: its style's, the table's and the list level's indents.
fn paragraph_props(p: &Paragraph, env: &ParaEnv) -> ResolvedPara {
    let doc = env.doc;
    let mut rp = doc.styles.resolve_para_in(&p.props, env.table.map(|t| &t.para));
    // Before Word 2013 layout (compatibility mode 15) a row split across pages divides its cells'
    // text at any line: widow/orphan control doesn't apply in a table (measured in modes 12, 14).
    if env.table.is_some() && doc.settings.effective_compat_mode() < wordcraft_doc::COMPAT_MODE_CURRENT {
        rp.widow_control = false;
    }
    if let Some(spacing) = env.read_line_spacing.filter(|s| s.is_finite() && (1.0..=2.0).contains(s)) {
        rp.line_spacing = wordcraft_doc::props::LineSpacing::Multiple(spacing);
    }
    // Indents in characters are measured in the paragraph mark's font size.
    if rp.indent_chars.iter().any(|c| *c != 0.0) {
        rp.set_char_unit(doc.styles.resolve_char_in(p.props.style.as_deref(), env.table.map(|t| &t.chr), &p.mark).size);
    }
    // Spacing in lines: a line is the section's line pitch when it has a line grid.
    if rp.space_lines.iter().any(|l| *l != 0.0) {
        rp.set_line_unit(env.grid.line.unwrap_or(wordcraft_doc::resolve::LINE_UNIT));
    }
    list_indents(&mut rp, p, env);
    // An empty paragraph that ends a section shows no shading and no borders, whether the next
    // section is continuous or starts a new page; one with text shows both, as does any other
    // empty paragraph (measured in Word for Windows, #3975).
    if p.section.is_some() && p.text.is_empty() {
        rp.shading = None;
        rp.borders = None;
    }
    // ODF (XSL's box model): padding takes room whether or not a side has a border.
    if doc.settings.odf.is_some() {
        odf_padding(&mut rp);
    }
    rp
}

/// ODF keeps a paragraph's padding on a side without a border (XSL's box model; Word drops it): the room
/// it takes is added to the spacing above or below, or to the indent beside.
fn odf_padding(rp: &mut ResolvedPara) {
    let [top, left, bottom, right] = rp.padding;
    rp.space_before += top;
    rp.space_after += bottom;
    // Padding is on a physical side, the indents on a logical one: in a right-to-left paragraph
    // the left padding is at its end.
    let (start, end) = if rp.bidi { (right, left) } else { (left, right) };
    rp.indent_left += start;
    rp.indent_right += end;
}

/// List level indents apply unless the paragraph sets its own, or, for a list from the style,
/// the style giving the list (or one based on it) does (`indents_over_list`). A paragraph
/// that switches its style's list off (`num: 0`) drops the styles' indents, as Word does.
fn list_indents(rp: &mut ResolvedPara, p: &Paragraph, env: &ParaEnv) {
    let own_left = p.props.indent_left.is_some() || p.props.indent_left_chars.is_some_and(|c| c != 0.0);
    let own_first = p.props.indent_first.is_some() || p.props.indent_first_chars.is_some_and(|c| c != 0.0);
    if let Some((_, lvl)) = &env.label {
        let (style_left, style_first) =
            if p.props.numbering.is_some() { (false, false) } else { env.doc.styles.indents_over_list(p.props.style.as_deref().unwrap_or("Normal")) };
        if !own_left && !style_left {
            rp.indent_left = lvl.indent;
        }
        if !own_first && !style_first {
            rp.indent_first = -lvl.hanging;
        }
    } else if p.props.numbering.is_some_and(|n| n.num == 0) {
        if !own_left {
            rp.indent_left = 0.0;
        }
        if !own_first {
            rp.indent_first = 0.0;
        }
    }
}

/// The first character, if it is to be a drop cap.
fn drop_cap_char(p: &Paragraph, rp: &ResolvedPara) -> Option<char> {
    (rp.drop_cap > 0)
        .then(|| p.text.chars().next())
        .flatten()
        .filter(|c| !matches!(*c, '\t' | LINE_BREAK | PAGE_BREAK | COLUMN_BREAK | OBJ | '\r' | ' '))
        .filter(|c| p.text.len() > c.len_utf8())
}

/// A field's result with the link of the reference it makes, if its run has none.
fn linked(rc: &Arc<ResolvedChar>, instr: &str) -> Arc<ResolvedChar> {
    match reference_link(instr) {
        Some(link) if rc.link.is_none() => {
            let mut linked = (**rc).clone();
            linked.link = Some(link);
            Arc::new(linked)
        }
        _ => rc.clone(),
    }
}

impl<'a> Shaped<'a> {
    fn new(b: Builder<'a>, eq_counter: u32) -> Self {
        Shaped {
            b,
            has_page_fields: false,
            notes: Vec::new(),
            obj_index: 0,
            drop_cap: None,
            drop_cap_w: 0.0,
            maths: Vec::new(),
            check_boxes: Vec::new(),
            text_objects: Vec::new(),
            enclosures: Vec::new(),
            rubies: Vec::new(),
            displays: Vec::new(),
            ptabs: Vec::new(),
            eq_counter,
            left: Vec::new(),
            bare: Vec::new(),
            runs: Vec::new(),
            shown_at: 0,
            shown_floor: 0,
        }
    }

    fn push(&mut self, slot: Slot, kind: ClKind, adv: f32, h: f32) {
        self.b.clusters.push(slot.cluster(kind, adv, (h, 0.0)));
    }

    /// Shape one run of the paragraph.
    fn run(&mut self, cx: &Cx, range: std::ops::Range<usize>, props: &CharProps) {
        let rc = cx.res.char(props);
        self.runs.push(ProofRun::of(range.clone(), &rc));
        let Some(text) = cx.p.text.get(range.clone()) else { return };
        if left_out(cx.env.doc, &rc, self.b.env.show_hidden, self.b.env.hide_deleted) {
            self.left_out_run(cx, &rc, &range, text);
        } else {
            self.visible_run(cx, (&rc, props), &range, text);
        }
    }

    /// A run left out of the layout: markers for its characters, so offsets stay.
    fn left_out_run(&mut self, cx: &Cx, rc: &Arc<ResolvedChar>, range: &std::ops::Range<usize>, text: &str) {
        match self.left.last_mut() {
            Some(last) if last.end == range.start => last.end = range.end,
            _ => self.left.push(range.clone()),
        }
        let si = self.b.style(rc, None, false, false);
        let g = self.b.glyphs.len() as u32;
        // Word still prints the note of a hidden reference mark (and numbers it); a deleted
        // reference is gone from the final text, note and all.
        let keeps_notes = !self.b.env.hide_deleted.hides(cx.env.doc, rc.del);
        for (i, c) in text.char_indices() {
            let mut note = None;
            if c == OBJ {
                if let Some(InlineObject::NoteRef { id, .. }) = cx.p.objects.get(self.obj_index)
                    && keeps_notes
                {
                    note = Some(*id);
                }
                self.obj_index += 1;
            }
            if let Some(id) = note {
                self.notes.push((self.b.clusters.len(), id));
            }
            let slot = Slot { start: range.start + i, end: range.start + i + c.len_utf8(), style: si, g };
            self.push(slot, ClKind::Marker, 0.0, 0.0);
        }
    }

    /// A run shown: its text, with the breaks and objects in it as clusters of their own.
    fn visible_run(&mut self, cx: &Cx, (rc, props): (&Arc<ResolvedChar>, &CharProps), range: &std::ops::Range<usize>, text: &str) {
        let shown_start = self.shown_at;
        let around = self.next_shown(cx, text.len());
        let mut seg = self.drop_cap_letter(cx, rc, text, range.start);
        if seg > 0 {
            // A drop cap is drawn apart from its word: nothing after it joins it, in this run or
            // in the runs after it (the letter can be formatted on its own).
            self.shown_floor = shown_start.saturating_add(seg);
        }
        // The first piece continues what came before the run. After a drop cap or a break nothing
        // joins: that letter is drawn apart, and a break is no letter. The same goes for the end.
        let mut before = if seg == 0 { around.before } else { "" };
        for (i, c) in text.char_indices() {
            if i < seg || !is_special(c) {
                continue;
            }
            if let Some(s) = text.get(seg..i) {
                self.b.shape_around(s, range.start + seg, rc, None, Dir::Para, ShapeContext { before, after: "" });
            }
            before = "";
            seg = i + c.len_utf8();
            let style = self.b.style(rc, None, false, false);
            let slot = Slot { start: range.start + i, end: range.start + i + c.len_utf8(), style, g: self.b.glyphs.len() as u32 };
            self.special(cx, c, slot, (rc, props));
        }
        if let Some(s) = text.get(seg..) {
            self.b.shape_around(s, range.start + seg, rc, None, Dir::Para, ShapeContext { before, after: around.after });
        }
    }

    /// The text shown on either side of the next `len` bytes shown, and moves past them. What
    /// comes before starts after a drop cap ([`Shaped::shown_floor`]).
    fn next_shown<'c>(&mut self, cx: &'c Cx, len: usize) -> ShapeContext<'c> {
        let Some(shown) = &cx.shown else { return ShapeContext::default() };
        let start = self.shown_at;
        self.shown_at = start.saturating_add(len);
        ShapeContext { before: shown.get(self.shown_floor.min(start)..start).unwrap_or(""), after: shown.get(self.shown_at..).unwrap_or("") }
    }

    /// Drop cap: the first character, sized so its capital spans `lines` lines. Returns how much
    /// of the run's text it took.
    fn drop_cap_letter(&mut self, cx: &Cx, rc: &Arc<ResolvedChar>, text: &str, start: usize) -> usize {
        let rp = cx.rp;
        let Some(c) = cx.drop_first.filter(|_| start == 0) else { return 0 };
        let Some(first) = text.get(..c.len_utf8()) else { return 0 };
        let line_h = (rc.size * 1.2).max(1.0);
        let lines = rp.drop_cap as f32;
        // Capital height is ~0.7 em: the letter's cap spans from line 1's caps to line N's baseline.
        let mut big = (**rc).clone();
        // `clamp` would panic here when the text itself is larger than 1000 pt.
        big.size = (((lines - 1.0) * line_h + rc.size * 0.7) / 0.7).min(1000.0).max(rc.size);
        if let Some(f) = &rp.drop_cap_font {
            big.font = f.clone();
            big.font_cs = f.clone();
            big.font_ea = Some(f.clone());
            big.font_ea_theme = None;
        }
        let before = self.b.clusters.len();
        self.b.shape(first, 0, &Arc::new(big), None);
        let w: f32 = self.b.clusters.get(before..).map(|c| c.iter().map(|c| c.adv).sum()).unwrap_or(0.0);
        // Dropped: the first lines step aside by the letter and its distance from the text.
        // In margin: they keep their indent and the letter hangs left of them.
        let indent = if rp.drop_cap_margin { 0.0 } else { w + rp.drop_cap_distance };
        self.drop_cap = Some((self.b.clusters.len() - before, rp.drop_cap, indent));
        self.drop_cap_w = w;
        // The letter hangs beside the text; lines flow at the indent `break_lines` adds.
        for c in self.b.clusters.iter_mut().skip(before) {
            c.adv = 0.0;
        }
        c.len_utf8()
    }

    /// The cluster for the special character `c` (a tab, a break or an object).
    fn special(&mut self, cx: &Cx, c: char, slot: Slot, (rc, props): (&Arc<ResolvedChar>, &CharProps)) {
        match c {
            '\t' => self.push(slot, ClKind::Tab, 0.0, 0.0),
            LINE_BREAK | '\r' => self.push(slot, ClKind::LineBreak, 0.0, 0.0),
            // Word ignores explicit page breaks in cells, preserving their source offsets.
            PAGE_BREAK if cx.env.table.is_some() => self.push(slot, ClKind::Marker, 0.0, 0.0),
            PAGE_BREAK => self.push(slot, ClKind::PageBreak, 0.0, 0.0),
            COLUMN_BREAK => self.push(slot, ClKind::ColumnBreak, 0.0, 0.0),
            _ => {
                let k = self.obj_index;
                self.obj_index += 1;
                self.object(cx, k, slot, (rc, props));
            }
        }
    }

    /// The cluster for the object `k`.
    fn object(&mut self, cx: &Cx, k: usize, slot: Slot, (rc, props): (&Arc<ResolvedChar>, &CharProps)) {
        let Some(o) = cx.p.objects.get(k) else {
            self.bare_marker(slot);
            return;
        };
        match o {
            _ if o.is_drawing() => self.drawing(cx, (k, o), slot, rc.position),
            InlineObject::Field { .. } => self.field(cx, (k, o), slot, rc),
            InlineObject::NoteRef { kind, id, custom } => self.note_ref(cx, (*kind, *id, custom), slot, rc),
            InlineObject::Equation { linear, display, math } => self.equation(cx, k, slot, rc, (linear, *display, math)),
            // A note separator's line: a short one, or one across the column.
            _ if o.as_note_separator().is_some() => {
                let cont = o.as_note_separator() == Some(true);
                let maxw = (cx.env.width - cx.rp.indent_left.max(0.0) - cx.rp.indent_right.max(0.0)).max(1.0);
                self.push(slot, ClKind::Object(k), if cont { maxw } else { crate::NOTE_SEP_W.min(maxw) }, 0.0);
            }
            InlineObject::Ruby { .. } => self.ruby(cx, o, slot, (rc, props)),
            InlineObject::Opaque { text, .. } => self.b.shape_atomic(text, slot.start, slot.end, rc),
            InlineObject::PositionalTab { align, relative_to, leader } => {
                self.push(slot, ClKind::Tab, 0.0, 0.0);
                self.ptabs.push((self.b.clusters.len() - 1, *align, *relative_to, *leader));
            }
            _ => self.bare_marker(slot),
        }
    }

    fn bare_marker(&mut self, slot: Slot) {
        self.bare.push(slot.start..slot.end);
        self.push(slot, ClKind::Marker, 0.0, 0.0);
    }

    /// A picture, shape or text box: inline, as wide and high as it is; a floating one takes no room.
    /// An inline drawing: it stands on the baseline, raised or lowered by its run's position
    /// (`raise`, points, as Word moves an inline picture with `w:position`). Its cluster reaches
    /// `obj_h` above the baseline and `obj_d` below it (negative when raised clear of it; `obj_h`
    /// negative when lowered further than its height, drawn with its top on the baseline).
    fn drawing(&mut self, cx: &Cx, (k, o): (usize, &InlineObject), slot: Slot, raise: f32) {
        let env = cx.env;
        // A hidden one takes no room, and with no height its line doesn't draw it.
        if let Some((w, saved_h, float)) = o.frame()
            && float.wrap == wordcraft_doc::para::Wrap::Inline
            && !float.hidden
        {
            // In Print Layout a picture wider than the line keeps its size. Reading columns
            // and text boxes scale oversized drawings to fit (`ParaEnv::fit_objects`).
            let maxw = (env.width - cx.rp.indent_left.max(0.0) - cx.rp.indent_right.max(0.0)).max(18.0);
            let h = env.fitted.iter().find(|(i, _)| *i == k).map_or(saved_h, |(_, h)| *h);
            // A horizontal rule takes its whole line; display draws it at its share. Measured for
            // a table column (an unbounded line) a share of its line asks for no width, following
            // the column rather than widening it; one of its own width asks for that.
            let w = match o {
                InlineObject::Shape { extra, .. } => match extra.hr {
                    Some(_) if env.width < crate::table::MEASURE_WIDE => maxw,
                    Some(hr) if hr.pct > 0.0 => 1.0,
                    _ => w,
                },
                _ => w,
            };
            // ODF uses the drawing's full height. Word drops the EMUs past a whole twip
            // (2,661,310 EMU becomes 4,191 twips, or 209.55 pt). Recover whole EMUs first
            // so a rounding error in the stored points cannot cost a whole twip.
            let h = if env.doc.settings.odf.is_some() { h } else { (((h as f64 * 12_700.0).round() / 635.0).floor() / 20.0) as f32 };
            let (w, h) = (w.clamp(1.0, 4000.0), h.clamp(1.0, 4000.0));
            let s = if env.fit_objects && w > maxw { maxw / w } else { 1.0 };
            // The line makes room for effects (shadows) around the picture too, and
            // for a rotated one's bounds, as Word does.
            let [el, et, er, eb] = float.effect_extent();
            let (px, py) = float.line_pad(w * s, h * s, env.doc.settings.effective_compat_mode() >= wordcraft_doc::COMPAT_MODE_CURRENT);
            let tall = h * s + et + eb + 2.0 * py;
            // Lowered further than its height, its top stays on the baseline while the line
            // reaches as far down as the lowering (Word, measured: a 6 pt picture lowered 30 pt
            // makes a 30 pt line); `obj_h` is then negative. Word's positions run to 1584 pt.
            let raise = if raise.is_finite() { raise.clamp(-1584.0, 1584.0) } else { 0.0 };
            self.b.clusters.push(slot.cluster(ClKind::Object(k), w * s + el + er + 2.0 * px, (tall + raise, -raise)));
            if let InlineObject::Shape { kind, story, .. } = o
                && (*kind == wordcraft_doc::para::ShapeKind::TextBox || story.is_some())
            {
                self.text_objects.push(k);
            }
        } else {
            self.push(slot, ClKind::Object(k), 0.0, 0.0);
        }
    }

    /// A field: a legacy form field, its code in braces, or its result.
    fn field(&mut self, cx: &Cx, (k, o): (usize, &InlineObject), slot: Slot, rc: &Arc<ResolvedChar>) {
        let InlineObject::Field { instr, result, code, locked, .. } = o else { return };
        let env = cx.env;
        let form = if env.field_codes != *code { None } else { o.legacy_form() };
        if let Some(wordcraft_doc::legacy_form::LegacyForm::CheckBox { size, .. }) = form {
            self.check_box((k, slot), rc, size);
        } else if let Some(text) = form.as_ref().and_then(|f| f.shown_text()) {
            // A drop-down shows its selected entry, whatever result was saved.
            self.b.shape_atomic(text, slot.start, slot.end, rc);
        } else if env.field_codes != *code {
            // The code in braces on grey, like Word's field shading.
            let mut shaded = (**rc).clone();
            if shaded.highlight.is_none() && shaded.shading.is_none() {
                shaded.shading = Some(FIELD_SHADING);
            }
            self.b.shape_atomic(&field_code_text(instr), slot.start, slot.end, &Arc::new(shaded));
        } else if *locked && crate::fields::field_name(instr) == "PAGEREF" {
            // A locked page reference keeps its result, as Word prints and exports it.
            self.b.shape_atomic(result, slot.start, slot.end, &linked(rc, instr));
        } else {
            self.field_result(cx, (instr, result), slot, rc);
        }
    }

    /// Word draws a legacy check box as a square as tall as the text's line (its ascent and
    /// descent), scaled to an explicit size, and takes that much room on the line (see
    /// `display::check_box`).
    fn check_box(&mut self, (k, slot): (usize, Slot), rc: &Arc<ResolvedChar>, size: Option<f32>) {
        let (a, d) = self.b.styles.get(slot.style as usize).map_or((rc.size * 0.8, rc.size * 0.2), |s| (s.ascent, s.descent));
        let scale = size.map_or(1.0, |sz| sz / rc.size.max(0.5));
        let (a, d) = (a * scale, d * scale);
        self.b.clusters.push(slot.cluster(ClKind::Object(k), a + d, (a.max(0.01), d)));
        self.check_boxes.push(k);
    }

    fn field_result(&mut self, cx: &Cx, (instr, result): (&str, &str), slot: Slot, rc: &Arc<ResolvedChar>) {
        let (start, end) = (slot.start, slot.end);
        match wordcraft_doc::eq::parse_overstrike(instr) {
            Some(o) => overstrike(&mut self.b, &o, instr, start, end, rc, &mut self.enclosures),
            None => {
                let (t, page_dep) = field_text_on(instr, result, cx.env.fields, cx.env.fields.page_at(start));
                self.has_page_fields |= page_dep;
                self.b.shape_atomic(&t, start, end, &linked(rc, instr));
            }
        }
    }

    /// A footnote or endnote reference: its mark, raised.
    fn note_ref(&mut self, cx: &Cx, (kind, id, custom): (NoteKind, u32, &str), slot: Slot, rc: &Arc<ResolvedChar>) {
        let doc = cx.env.doc;
        let num = if custom.is_empty() {
            let fmt = match kind {
                NoteKind::Footnote => doc.settings.footnote_format,
                NoteKind::Endnote => doc.settings.endnote_format,
            };
            cx.env.fields.note_mark(id, fmt)
        } else {
            custom.into()
        };
        let mut sup = (**rc).clone();
        sup.vert_align = wordcraft_doc::props::VertAlign::Superscript;
        self.b.shape_atomic(&num, slot.start, slot.end, &Arc::new(sup));
        self.notes.push((self.b.clusters.len().saturating_sub(1), id));
    }

    fn equation(&mut self, cx: &Cx, k: usize, slot: Slot, rc: &Arc<ResolvedChar>, (linear, display, math): (&str, bool, &wordcraft_doc::math::Math)) {
        let avail = (cx.env.width - cx.rp.indent_left.max(0.0) - cx.rp.indent_right.max(0.0)).max(12.0);
        let ml = crate::math::layout_equation(math, linear, rc, display, avail, &cx.math_props, &mut self.eq_counter);
        // The line is at least as tall as the text around it.
        let (a, d) = self.b.styles.get(slot.style as usize).map(|s| (s.ascent, s.descent)).unwrap_or((0.0, 0.0));
        self.b.clusters.push(slot.cluster(ClKind::Object(k), ml.width, (ml.ascent.max(a).max(0.01), ml.descent.max(d))));
        if display {
            self.displays.push((self.b.clusters.len() - 1, math.jc));
        }
        self.maths.push((k, Arc::new(ml)));
    }

    fn ruby(&mut self, cx: &Cx, o: &InlineObject, slot: Slot, (rc, props): (&Arc<ResolvedChar>, &CharProps)) {
        let InlineObject::Ruby { base, ruby, align, size, raise, props: ruby_props, .. } = o else { return };
        let mut rr = (*cx.res.char(&props.clone().overlaid(ruby_props))).clone();
        let size = if size.is_finite() { size.clamp(1.0, 1584.0) } else { rc.size * 0.5 };
        (rr.size, rr.size_cs, rr.position) = (size, size, 0.0);
        rr.vert_align = wordcraft_doc::props::VertAlign::Baseline;
        let raise = if raise.is_finite() { raise.clamp(0.0, 1584.0) } else { rc.size };
        if let Some(r) = self.b.ruby(base, ruby, *align, raise, (slot.start, slot.end), (rc, &Arc::new(rr))) {
            self.rubies.push(r);
        }
    }
}

/// The text break opportunities and hyphenation points come from: the paragraph's as laid out.
/// Hidden text that is not shown and, without markup, tracked deletions are left out, so a space
/// or soft hyphen there is no place to break, and words are hyphenated as they read. An object
/// with nothing to show is left out too: its U+FFFC has the line-break class CB, but a bookmark
/// never moves a break.
struct BreakText<'a> {
    text: std::borrow::Cow<'a, str>,
    /// For each char of `text`, its end there and in the paragraph.
    ends: Vec<(usize, usize)>,
    skipped: bool,
}

impl<'a> BreakText<'a> {
    fn new(source: &'a str, mut skip: Vec<std::ops::Range<usize>>) -> Self {
        skip.sort_unstable_by_key(|range| range.start);
        let (text, ends) = break_text(source, &skip);
        BreakText { text, ends, skipped: !skip.is_empty() }
    }

    /// The offset in the paragraph of the offset `i` in the text.
    fn to_para(&self, i: usize) -> Option<usize> {
        if self.skipped { self.ends.binary_search_by_key(&i, |end| end.0).ok().and_then(|k| self.ends.get(k)).map(|end| end.1) } else { Some(i) }
    }
}

/// Mark the clusters a line may break after.
fn mark_break_opportunities(clusters: &mut [Cluster], bt: &BreakText, rp: &ResolvedPara, source: &str, styles: &[StyleRun]) {
    // The slashes in a complex-script run (`w:cs`, or `w:rtl`), by their offset in the paragraph:
    // Word breaks around those as around Thai.
    let cs_slashes: std::collections::HashSet<usize> = clusters
        .iter()
        .filter(|c| source.get(c.start..c.end) == Some("/") && styles.get(c.style as usize).is_some_and(|s| s.rc.cs || s.rc.rtl))
        .map(|c| c.start)
        .collect();
    let cs_slash = |i: usize| !cs_slashes.is_empty() && bt.to_para(i + 1).is_some_and(|end| cs_slashes.contains(&(end - 1)));
    let opps: std::collections::HashSet<usize> = break_positions(&bt.text, rp, &cs_slash).into_iter().filter_map(|i| bt.to_para(i)).collect();
    for c in clusters.iter_mut() {
        c.break_after = opps.contains(&c.end) || matches!(c.kind, ClKind::Object(_) | ClKind::Tab);
    }
    glue_objects(clusters);
}

/// An inline object that takes room on the line (an inline picture, equation, legacy form check
/// box or inline shape) is a character of the word it touches: Word keeps it and the text right
/// after it (no space between) on one line. Zero-size objects (float anchors, empty separators)
/// keep their break.
///
/// Touching sized objects (only markers between them) go with that word as one unit, as in Word:
/// `glue` is where the run of sized objects starts while only objects and markers follow it;
/// markers between them and the text keep no break either.
pub(crate) fn glue_objects(clusters: &mut [Cluster]) {
    let mut glue: Option<usize> = None;
    for i in 0..clusters.len() {
        let Some(kind) = clusters.get(i).map(|c| (c.kind, c.adv > 0.0 || c.obj_h > 0.0)) else { break };
        match kind {
            (ClKind::Marker, _) => {}
            (ClKind::Text, _) => {
                for c in glue.and_then(|g| clusters.get_mut(g..i)).into_iter().flatten() {
                    c.break_after = false;
                }
                glue = None;
            }
            (ClKind::Object(_), true) => glue = glue.or(Some(i)),
            _ => glue = None,
        }
    }
}

/// The list label, shaped; none on a paragraph containing only a page break, nor on one that goes
/// on from the line of the paragraph before (#3986): Word hides it there. The list counter has
/// already advanced, so the following item keeps its number.
fn list_label(cx: &Cx, b: &mut Builder, mark_style: u32) -> Option<Label> {
    let (p, rp) = (cx.p, cx.rp);
    let break_only =
        b.clusters.iter().any(|c| c.kind == ClKind::PageBreak) && b.clusters.iter().all(|c| matches!(c.kind, ClKind::PageBreak | ClKind::Marker));
    let (text, lvl) = cx.env.label.as_ref().filter(|_| !break_only && !cx.env.joined)?;
    let mut rc = cx.res.char(&p.mark.clone().overlaid(&lvl.chr));
    // Word never kerns a list number, whatever the kerning of the paragraph mark or the level
    // (measured in Word for Mac: "11)" in Times New Roman with kerning on is 16 pt wide, not
    // the 15.55 pt of the kerned "11", so it passes a 312-twip hanging indent and the text goes on
    // to the next tab stop).
    Arc::make_mut(&mut rc).kern = 0.0;
    // A bullet no installed font can draw would come from whatever icon font has its
    // private-use code (Font Awesome's Twitter logo at U+F081, #1683): it shows the level's
    // default bullet instead.
    let fixed = undrawable_bullet(b.db, text, lvl, &rc)
        .then(|| wordcraft_doc::numbering::default_bullet(usize::from(rp.numbering.map_or(0, |n| n.level))).to_string());
    let text: &str = fixed.as_deref().unwrap_or(text);
    // A Symbol/Wingdings bullet (U+F0B7…) is drawn as its Unicode equivalent when the font
    // isn't installed (shaping maps it); the label's text reads as that character too.
    let shown = |t: &str| -> String { wordcraft_doc::symbol_fonts::map_text(&rc.font, t) };
    let cl = shape_label(b, text, &rc, rp.bidi);
    let mut glyphs = Vec::new();
    let mut runs: Vec<LabelRun> = Vec::new();
    let mut ascent = 0.0f32;
    let mut x = 0.0;
    let mut style = mark_style;
    for c in &cl.clusters {
        style = c.style;
        if let Some(st) = b.styles.get(style as usize) {
            ascent = ascent.max(st.ascent + st.shift.max(0.0));
        }
        let g0 = glyphs.len();
        for g in cl.glyphs.get(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
            glyphs.push(Glyph { dx: g.dx + x, ..*g });
        }
        // A label in an All Caps paragraph reads as the capitals drawn (#1473).
        let chars: String = shown(text.get(c.start..c.end).unwrap_or("")).chars().map(|ch| caps_char(&rc, ch)).collect();
        match runs.last_mut() {
            Some(r) if r.style == c.style => {
                r.glyphs.end = glyphs.len();
                r.text.push_str(&chars);
            }
            _ => runs.push(LabelRun { style: c.style, glyphs: g0..glyphs.len(), text: chars }),
        }
        x += c.adv;
    }
    let font_notice = b.merge_font_notices(cl.clusters.iter().map(|cluster| cluster.font_notice));
    Some(Label { text: shown(text), ascent, style, glyphs, runs, x: 0.0, width: x, text_x: 0.0, font_notice })
}

/// A label's clusters (in visual order) and the glyphs they index, shaped and taken back out of
/// the builder.
struct LabelShape {
    clusters: Vec<Cluster>,
    glyphs: Vec<Glyph>,
}

/// Shape a label's `text`. A right-to-left paragraph's label reads right to left too ("1." shows
/// as ".1"), and its brackets are mirrored (UAX #9 L4), which the shaper does for the runs the
/// levels report as right to left ("(" drawn as ")"), so "(1)" reads "(1)" and not ")1(".
fn shape_label(b: &mut Builder, text: &str, rc: &Arc<ResolvedChar>, bidi: bool) -> LabelShape {
    let lv = if bidi { bidi_levels(text, true) } else { Vec::new() };
    let before_c = b.clusters.len();
    let before_g = b.glyphs.len();
    b.shape_with(text, 0, rc, None, if lv.is_empty() { Dir::Guess } else { Dir::Own(&lv) });
    let mut clusters: Vec<Cluster> = b.clusters.drain(before_c..).collect();
    if !lv.is_empty() {
        let cl_lv: Vec<u8> = clusters.iter().map(|c| lv.get(c.start).copied().unwrap_or(1)).collect();
        let order = visual_order(&cl_lv);
        clusters = order.iter().filter_map(|&i| clusters.get(i).cloned()).collect();
    }
    // The clusters index glyphs by position in the builder: keep the label's, with them rebased.
    let glyphs: Vec<Glyph> = b.glyphs.get(before_g..).map(<[Glyph]>::to_vec).unwrap_or_default();
    for c in &mut clusters {
        c.g0 = c.g0.saturating_sub(before_g as u32);
        c.g1 = c.g1.saturating_sub(before_g as u32);
    }
    b.glyphs.truncate(before_g);
    LabelShape { clusters, glyphs }
}

/// Where the paragraph's graphemes would be split by the shaping: shaping happens separately per
/// font/style segment. Segment-local grapheme starts can therefore land inside a paragraph
/// grapheme (e.g. an emoji whose components use different fallback faces). The drawing segments
/// are retained and only those illegal edit stops recorded.
fn joined_cluster_starts(p: &Paragraph, clusters: &[Cluster]) -> Vec<usize> {
    if p.text.is_ascii() {
        return Vec::new();
    }
    let boundaries = wordcraft_doc::cluster::cluster_starts(&p.text);
    let mut joined: Vec<usize> =
        clusters.iter().filter_map(|c| (c.start < p.text.len() && boundaries.binary_search(&c.start).is_err()).then_some(c.start)).collect();
    joined.sort_unstable();
    joined.dedup();
    joined
}

/// The paragraph's text without the runs left out of the layout, if it has letters that join their
/// neighbours: a letter joins the next one on the page, across a change of formatting and past
/// text that isn't shown (#4093). `None` for every other paragraph, which don't need it.
fn shown_text(cx: &Cx) -> Option<String> {
    let text = &cx.p.text;
    if text.is_ascii() || !text.chars().any(wordcraft_fonts::joins_cursively) {
        return None;
    }
    let mut shown = String::with_capacity(text.len());
    for (range, props) in cx.p.run_ranges() {
        let rc = cx.res.char(props);
        if !left_out(cx.env.doc, &rc, cx.env.show_hidden, cx.env.hide_deleted)
            && let Some(run) = text.get(range)
        {
            shown.push_str(run);
        }
    }
    Some(shown)
}

#[cfg(test)]
thread_local! {
    /// Font resolutions done for automatic spacing on this test thread (separate from shaping).
    static AUTO_SPACE_FONT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct EastAsianRun<'a> {
    end: usize,
    props: &'a CharProps,
    /// Outer `None` means not looked up yet; `Some(None)` remembers an absent or uninstalled font.
    installed: Option<Option<wordcraft_fonts::FaceRef>>,
}

/// Determine whether the Asian side of an automatic-spacing boundary lacks a glyph in its
/// installed East Asian font. Build the run index on the first boundary, then resolve only the
/// run containing that character. Repeated boundaries in the run reuse its resolution.
fn auto_space_font_lacks<'a>(cx: &'a Cx<'_>, db: &'a wordcraft_fonts::FontDb) -> impl FnMut(usize, char) -> bool + 'a {
    let mut runs = None;
    move |at, c| {
        let runs = runs.get_or_insert_with(|| {
            cx.p.run_ranges().map(|(range, props)| EastAsianRun { end: range.end, props, installed: None }).collect::<Vec<_>>()
        });
        // Runs come in byte order, including the formatting of inline objects' shown text.
        let index = runs.partition_point(|run| run.end <= at);
        let Some(run) = runs.get_mut(index) else { return false };
        let face = run.installed.get_or_insert_with(|| {
            #[cfg(test)]
            AUTO_SPACE_FONT_LOOKUPS.with(|count| count.set(count.get() + 1));
            let rc = cx.res.char(run.props);
            let face = super::chars::east_asian_font(cx.env.doc, &rc).map(|f| wordcraft_fonts::word::resolve_in(db, f, rc.bold, rc.italic));
            face.filter(|r| !r.substituted).map(|r| r.face)
        });
        face.is_some_and(|face| !face.covers(c))
    }
}

/// Lay out one paragraph.
pub fn layout_para(p: &Paragraph, env: &ParaEnv) -> ParaLayout {
    #[cfg(test)]
    crate::test_fonts();
    layout_para_in(p, env, wordcraft_fonts::FontDb::global())
}

/// Lay out one paragraph against `db`.
pub(crate) fn layout_para_in(p: &Paragraph, env: &ParaEnv, db: &wordcraft_fonts::FontDb) -> ParaLayout {
    let doc = env.doc;
    let rp = paragraph_props(p, env);
    let res = Resolver { doc, style: p.props.style.as_deref(), table: env.table.map(|t| &t.chr) };
    let levels = bidi_levels(&p.text, rp.bidi);
    let b = Builder {
        env,
        db,
        exact_lines: matches!(rp.line_spacing, wordcraft_doc::props::LineSpacing::Exactly(_)),
        styles: Vec::new(),
        style_index: Default::default(),
        glyphs: Vec::new(),
        clusters: Vec::new(),
        levels,
        shown: Vec::new(),
        substituted: Vec::new(),
        font_notices: Default::default(),
    };
    let mut cx =
        Cx { p, env, rp: &rp, res, math_props: doc.settings.math.clone().unwrap_or_default(), drop_first: drop_cap_char(p, &rp), shown: None };
    cx.shown = shown_text(&cx);
    let mut sh = Shaped::new(b, env.eq_number);
    let mark_rc = cx.res.char(&p.mark);
    let mark_style = sh.b.style(&mark_rc, None, false, false);
    for (range, props) in p.run_ranges() {
        sh.run(&cx, range, props);
    }
    if rp.snap_to_grid {
        snap_chars(&mut sh.b, &p.text, &env.grid);
    }
    // Text snapping to every cell of a character grid (`snapToChars`) keeps to its cells. On a
    // `linesAndChars` grid Word keeps the automatic space, as on a line grid (#6584).
    let auto_space = if rp.snap_to_grid && env.grid.snap_all && env.grid.chars.is_some() {
        Vec::new()
    } else {
        auto_space(&mut sh.b, &p.text, rp.auto_space_de, rp.auto_space_dn, auto_space_font_lacks(&cx, db))
    };
    let mut skip = sh.left.clone();
    skip.extend(sh.bare.iter().cloned());
    let bt = BreakText::new(&p.text, skip);
    mark_break_opportunities(&mut sh.b.clusters, &bt, &rp, &p.text, &sh.b.styles);
    let label = list_label(&cx, &mut sh.b, mark_style);
    let joined_cluster_starts = joined_cluster_starts(p, &sh.b.clusters);
    let Shaped {
        b,
        has_page_fields,
        notes,
        drop_cap,
        drop_cap_w,
        maths,
        check_boxes,
        text_objects,
        enclosures,
        rubies,
        displays,
        ptabs,
        left,
        runs,
        ..
    } = sh;
    let mut pl = ParaLayout {
        rp,
        substituted: b.substituted,
        font_notices: b.font_notices.sets,
        styles: b.styles,
        glyphs: b.glyphs,
        clusters: b.clusters,
        shown: b.shown,
        lines: Vec::new(),
        label,
        height: 0.0,
        text_len: p.text.len(),
        joined_cluster_starts,
        has_page_fields,
        notes,
        issues: env.proofing.map(|o| proof_issues(p, &runs, &o, env.typing_word, is_list_item(doc, p))).unwrap_or_default(),
        drop_cap,
        hyph_after: Vec::new(),
        bidi_levels: b.levels,
        drop_cap_w,
        maths,
        check_boxes,
        text_objects,
        rubies,
        displays,
        ptabs,
        left_out: Vec::new(),
        enclosures,
        auto_space,
        joined: env.joined,
        row_est: 0.0,
    };
    let auto = env.doc.settings.auto_hyphenation && !pl.rp.suppress_hyphens;
    pl.hyph_after = hyphenation_points(&bt.text, |i| bt.to_para(i), &pl, auto, env.doc.settings.hyphenate_caps, &runs);
    // A paragraph whose text and mark are all a deletion the layout leaves out (a deleted
    // paragraph in the final text, or moved-away text marked Hidden) is gone: it takes no room.
    // So is one whose mark is hidden and whose text is empty or hidden too: Word shows nothing of
    // it, not even its list number, though the number is counted (#3982).
    let mark_left_out = env.hide_deleted.hides(doc, mark_rc.del) || (mark_rc.hidden && !env.show_hidden);
    let gone = mark_left_out && (p.text.is_empty() || left.first() == Some(&(0..p.text.len())));
    pl.left_out = left;
    keep_graphemes_whole(&mut pl);
    break_lines(&mut pl, env, mark_style, env.label.as_ref().map(|(_, l)| l), &p.text);
    if gone {
        collapse(&mut pl);
    }
    pl
}

/// Neither ordinary nor hyphenated wrapping may split a drawing group inside a grapheme.
fn keep_graphemes_whole(pl: &mut ParaLayout) {
    for c in &mut pl.clusters {
        c.break_after &= pl.joined_cluster_starts.binary_search(&c.end).is_err();
    }
    pl.hyph_after.retain(|&k| pl.clusters.get(k as usize).is_some_and(|c| pl.joined_cluster_starts.binary_search(&c.end).is_err()));
    for k in pl.hyph_after.clone() {
        if let Some(c) = pl.clusters.get_mut(k as usize) {
            c.break_after = true;
        }
    }
}

/// The width of the word that starts at each cluster: the clusters up to the first break
/// opportunity that isn't a hyphenation point, their advance, spaces aside.
///
/// The word is the same set the scan this replaces gathered, which stopped at that first
/// opportunity rather than running on to the end of the paragraph.
///
/// Every word is measured once, before the line is broken, so a word that has to be measured
/// again — it doesn't fit the span beside a floating object, so it moves on to the next row —
/// costs a lookup rather than another pass over it (#18, #3412).
///
/// The width is the sum of the advances, the negative ones included: a font that pulls a glyph
/// back takes the width off again, so a word whose advances alternate is measured by that sum
/// and not by how wide it gets on the way. The sum is taken over the whole word for that
/// reason, and the words after a break are left out of it: they are words of their own.
///
/// The sum is added up from the word's end rather than its start, which is the same number in
/// all but the last bits of a float: the sum a float holds depends on the order it is added in,
/// and the two differ by far less than the tenth of a point the comparison that uses the width
/// allows.
pub(crate) fn word_widths(clusters: &[Cluster], hyph_after: &[u32]) -> Vec<f32> {
    let n = clusters.len();
    let mut width = vec![0.0f32; n + 1];
    for k in (0..n).rev() {
        let c = &clusters[k];
        let adv = if c.kind == ClKind::Space { 0.0 } else { c.adv };
        // The word ends at a break opportunity. A hyphenation point isn't one: the break there
        // is optional, so the word runs on to the next.
        width[k] = if c.break_after && hyph_after.binary_search(&(k as u32)).is_err() { adv } else { adv + width[k + 1] };
    }
    width
}

/// Lays a paragraph out as nothing: no height, no spacing, no label, its lines (kept for the
/// caret and hit testing) all at its top with no height.
fn collapse(pl: &mut ParaLayout) {
    for l in &mut pl.lines {
        l.top = 0.0;
        l.height = 0.0;
        l.baseline = 0.0;
    }
    pl.height = 0.0;
    pl.rp.space_before = 0.0;
    pl.rp.space_after = 0.0;
    pl.label = None;
    // It draws nothing, so no font it asks for is shown in another (its label was shaped).
    pl.substituted.clear();
    pl.font_notices.clear();
    // Its shading and borders would be drawn across the page at no height.
    pl.rp.shading = None;
    pl.rp.borders = None;
}

fn break_text<'a>(source: &'a str, skip: &[std::ops::Range<usize>]) -> (std::borrow::Cow<'a, str>, Vec<(usize, usize)>) {
    // The text and, for each char of it, its end there and in the paragraph.
    if skip.is_empty() {
        (source.into(), Vec::new())
    } else {
        let (mut text, mut ends) = (String::new(), Vec::new());
        let mut next = skip.iter().peekable();
        for (i, c) in source.char_indices() {
            // `skip` is in order: skip the ranges that end here, then is `i` in the next one?
            while next.next_if(|r| r.end <= i).is_some() {}
            if next.peek().is_some_and(|r| r.start <= i) {
                continue;
            }
            text.push(c);
            ends.push((text.len(), i + c.len_utf8()));
        }
        (text.into(), ends)
    }
}

/// A character that continues a word or a path segment after a slash: a letter, a digit or `_`.
fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The places a line of `text` may break after. `cs_slash(i)`: whether the slash at offset `i` is in
/// a complex-script run (`w:cs`).
fn break_positions(text: &str, rp: &wordcraft_doc::resolve::ResolvedPara, cs_slash: &dyn Fn(usize) -> bool) -> Vec<usize> {
    let mut found = Vec::new();
    // Measured in Word for Windows (compatibility modes 14 and 15, Thai in `w:cs` runs): a slash
    // with Thai after it is a place to break after ("planning/" | "แผนการ", "2563/" | "แผนการ",
    // ".../wiki/" | "ภาษาไทย"). One with Thai only before it is when the slash itself is in a
    // `w:cs` run, as Thai text types it ("ปีงบประมาณ/" | "2563"), not when it is in a Latin run
    // ("แผนการ" + "/planning" stays whole). Between Latin letters and digits it never is.
    let thai = |c: Option<char>| c.is_some_and(|c| matches!(c, '\u{0e00}'..='\u{0e7f}'));
    let next_char = |i: usize| text.get(i..).and_then(|t| t.chars().next());
    let break_after_slash = |i: usize| {
        text.get(..i).and_then(|t| t.strip_suffix('/')).is_some_and(|t| thai(next_char(i)) || (cs_slash(i - 1) && thai(t.chars().next_back())))
            && next_char(i).is_some_and(char::is_alphanumeric)
    };
    for (i, o) in unicode_linebreak::linebreaks(text) {
        // Word keeps "and/or" and web addresses whole: no break right after a slash before a letter,
        // digit or underscore ("/_back"), unless Thai is next to it (above), nor after the question
        // mark of a query ("/?type="), which takes an ASCII one (a question mark in CJK text keeps
        // its break). A word too long for the line still breaks anywhere.
        let next = next_char(i);
        let after_slash = match text.get(..i).and_then(|t| t.chars().next_back()) {
            Some('/') => next.is_some_and(word_char) && !break_after_slash(i),
            Some('?') => next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_'),
            _ => false,
        };
        if (o == unicode_linebreak::BreakOpportunity::Allowed || i < text.len()) && !after_slash {
            found.push(i);
        }
    }
    let thai_slash_breaks: Vec<usize> = text.match_indices('/').map(|(i, _)| i + 1).filter(|&i| break_after_slash(i)).collect();
    if !thai_slash_breaks.is_empty() {
        found.extend(thai_slash_breaks);
        found.sort_unstable();
        found.dedup();
    }
    // UAX #14 (LB13) also forbids a break between a space and a slash, so with the break after the
    // slash gone as well, "caption /word" had no break at all and the word split mid-letter. Word
    // wraps "/word" whole to the next line: break before a slash that starts a word.
    let before_slash: Vec<usize> = text
        .match_indices('/')
        .filter(|&(i, _)| {
            text.get(..i).and_then(|t| t.chars().next_back()).is_some_and(|c| c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}'))
                && text.get(i + 1..).and_then(|t| t.chars().next()).is_some_and(word_char)
        })
        .map(|(i, _)| i)
        .collect();
    if !before_slash.is_empty() {
        found.extend(before_slash);
    }
    // A `w:cs` slash between a Latin letter or digit and Thai goes with the Thai: Word breaks
    // before it too ("planning" | "/แผนการ"), where LB13 forbids a break before a slash.
    found.extend(text.match_indices('/').map(|(i, _)| i).filter(|&i| {
        let prev = text.get(..i).and_then(|t| t.chars().next_back());
        cs_slash(i) && thai(next_char(i + 1)) && prev.is_some_and(|c| c.is_alphanumeric() && !thai(Some(c)))
    }));
    // Word breaks after a space whatever follows it, where UAX #14 keeps a space with a closing
    // bracket or punctuation after it (LB13: "x :=", "false );", "JDK} ,") and an opening bracket
    // with the space after it (LB14: "( word"). Measured in Word for Mac and Windows: the next line
    // starts with ":=", ";", ",", ".", ")", "]", "}", "!", "?", "%", or with "word" after "( ". Not
    // before another space or a no-break space: the spaces stay together; nor before a word joiner
    // or a zero-width space, which UAX #14 never lets start a line (LB11, LB7).
    found.extend(text.match_indices(' ').map(|(i, _)| i + 1).filter(|&i| {
        text.get(i..).and_then(|t| t.chars().next()).is_some_and(|c| !c.is_whitespace() && !matches!(c, '\u{2060}' | '\u{FEFF}' | '\u{200B}'))
    }));

    // Word breaks after a hyphen even when a digit follows ("2016-" / "2022"), where UAX #14
    // keeps a hyphen and a number together (LB25), and when a slash and a letter follow
    // ("Dataprotection-" / "/Secrecyviolation", #3408), where LB13 forbids a break before the
    // slash: add those positions back. Word keeps "fitness-/1589" whole, so a slash before a digit
    // gains no break. Word also breaks between two hyphens in a row ("--------" is a ruled line
    // that wraps at any hyphen), where UAX #14 keeps them together (LB21): without it a row of
    // hyphens after a gap moves to the next line whole instead of filling the line first. Word
    // breaks before an opening guillemet too ("«North Ural»-" / "«Branch»", "Ural-" / "«Branch»"),
    // where UAX #14 keeps a hyphen with a quotation mark after it (LB19). Only
    // U+002D is added here; a non-breaking hyphen (U+2011) and a minus sign (U+2212) stay
    // unbreakable, and the other dashes keep their ordinary UAX #14 breaks.
    let hyphen_breaks: Vec<usize> = text
        .match_indices('-')
        .filter_map(|(pos, _)| {
            let i = pos + 1;
            let mut next = text.get(i..).unwrap_or_default().chars();
            match next.next() {
                Some(n) if n.is_ascii_digit() => Some(i),
                Some('/') => next.next().is_some_and(char::is_alphabetic).then_some(i),
                Some('-') => Some(i),
                // Only an opening «: a letter or digit follows it. In German and Danish quotes
                // (»Haupt-« und) the « closes, and a break would strand it on the next line.
                Some('«') => next.next().is_some_and(char::is_alphanumeric).then_some(i),
                _ => None,
            }
        })
        .collect();
    found.extend(hyphen_breaks);
    // The breaks added above come after UAX #14's: put them back in order.
    found.sort_unstable();
    found.dedup();
    // Myanmar has no spaces between words: it wraps between syllables.
    if text.chars().any(|c| matches!(u32::from(c), 0x1000..=0x109F | 0xA9E0..=0xA9FF | 0xAA60..=0xAA7F)) {
        found.extend(wordcraft_doc::cluster::myanmar_breaks(text));
        found.sort_unstable();
        found.dedup();
    }
    // UAX #14 breaks between a full stop and an opening parenthesis; Word keeps
    // "2023.(Example" whole and wraps it at the space before.
    found.retain(|&i| !(text.get(..i).is_some_and(|t| t.ends_with('.')) && text.get(i..).is_some_and(|t| t.starts_with('('))));
    // Asian typography: kinsoku and breaking Latin words anywhere.
    crate::kinsoku::apply(text, &mut found, rp.kinsoku, rp.word_wrap);
    found
}

#[cfg(test)]
mod padding_tests {
    /// ODF padding is physical: a right-to-left paragraph's left padding widens its end indent
    /// (the indents being logical), a left-to-right one's its start indent.
    #[test]
    fn a_right_to_left_paragraphs_left_padding_is_at_its_end() {
        let doc = wordcraft_doc::Document::new();
        let mut rp = doc.styles.resolve_para(&wordcraft_doc::props::ParaProps::default());
        rp.padding = [1.0, 10.0, 2.0, 3.0];
        let (left, right) = (rp.indent_left, rp.indent_right);
        let mut ltr = rp.clone();
        super::odf_padding(&mut ltr);
        assert_eq!((ltr.indent_left - left, ltr.indent_right - right), (10.0, 3.0));
        rp.bidi = true;
        super::odf_padding(&mut rp);
        assert_eq!((rp.indent_left - left, rp.indent_right - right), (3.0, 10.0));
        // Shown on the page: the left padding still on the left.
        assert_eq!(rp.visual_indents(), (right + 10.0, left + 3.0));
        assert_eq!((rp.space_before, rp.space_after), (ltr.space_before, ltr.space_after));
    }
}

#[cfg(test)]
mod auto_space_lookup_tests {
    use super::*;
    use crate::{LayoutCache, LayoutOptions, Placed, layout};
    use wordcraft_doc::props::ThemeFont;
    use wordcraft_doc::{Path, StoryRef};

    /// Count only the additional font resolutions made by automatic spacing in a real layout.
    fn layout_and_lookups(doc: &Document) -> (Arc<ParaLayout>, usize) {
        crate::test_fonts();
        let before = AUTO_SPACE_FONT_LOOKUPS.with(std::cell::Cell::get);
        let result = layout(doc, &mut LayoutCache::new(), &LayoutOptions::default());
        let after = AUTO_SPACE_FONT_LOOKUPS.with(std::cell::Cell::get);
        let paragraph = result.pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Lines { para, .. } => Some(para.clone()),
                _ => None,
            })
            .unwrap();
        (paragraph, after - before)
    }

    fn themed(text: &str) -> Document {
        let mut doc = Document::from_text(text);
        Arc::make_mut(&mut doc.styles).default_chr.font_ea_theme = Some(ThemeFont::MinorEastAsia);
        doc.passthrough.insert("wordcraft:theme.fonts".into(), Arc::new(b"minor\tface\tea\t\nminor\tscript\tJpan\tMissing Theme Face\n".to_vec()));
        doc
    }

    #[test]
    fn auto_space_skips_font_lookups_without_a_boundary() {
        for text in ["école française", "漢字漢字", "école 漢字"] {
            let mut doc = themed(text);
            let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            let end = text.chars().next().unwrap().len_utf8();
            p.format(0, end, &|c: &mut CharProps| c.bold = Some(true)).unwrap();
            let (para, lookups) = layout_and_lookups(&doc);
            assert!(para.auto_space.is_empty(), "{text}");
            assert_eq!(lookups, 0, "{text} has no automatic-spacing boundary");
        }
    }

    #[test]
    fn auto_space_resolves_each_boundary_run_only_once() {
        let prefix = "é ";
        let middle = "A漢B漢C";
        let mut doc = themed(&format!("{prefix}{middle} é"));
        let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.format(0, prefix.len(), &|c: &mut CharProps| c.bold = Some(true)).unwrap();
        p.format(prefix.len() + middle.len(), p.text.len(), &|c: &mut CharProps| c.italic = Some(true)).unwrap();
        let (para, lookups) = layout_and_lookups(&doc);
        assert_eq!(para.auto_space.len(), 4, "each side of both ideographs gets space");
        assert_eq!(lookups, 1, "all four boundaries use the same Asian run");
    }

    #[test]
    fn auto_space_resolves_an_asian_field_result_in_its_own_run() {
        let mut doc = themed("AB");
        let props = CharProps { font_ea_theme: Some(ThemeFont::MinorEastAsia), ..Default::default() };
        let field = InlineObject::Field {
            instr: "MERGEFIELD name".into(),
            result: "漢".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(1, field, &props).unwrap();
        let (para, lookups) = layout_and_lookups(&doc);
        assert_eq!(para.auto_space.len(), 2, "the shown ideograph has a boundary on each side");
        assert_eq!(lookups, 1);
        // An installed face without ideographs suppresses both gaps, even though a different
        // face actually draws the field result.
        doc.passthrough.insert("wordcraft:theme.fonts".into(), Arc::new(b"minor\tface\tea\tSource Serif 4\n".to_vec()));
        let (para, lookups) = layout_and_lookups(&doc);
        assert!(para.auto_space.is_empty());
        assert_eq!(lookups, 1);
    }
}
