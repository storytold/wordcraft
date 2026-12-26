use wordcraft_layout::HideDeleted;

use super::doc_state::{Selection, TypedWord, typed_range};
use super::locale::SYSTEM_LOCALE;
use super::snapshot_types::LayoutEntry;
use super::view::DRAFT_WIDTH;
use super::{Arc, DocLayout, Document, LayoutCache, LayoutOptions, Session, StoryRef, Value, ViewMode};

impl Session {
    /// The current layout (recomputed when the document or view changed).
    pub fn layout(&mut self) -> Arc<DocLayout> {
        let typing = self.typing_word();
        self.layout_with(typing)
    }

    /// [`Session::layout`] as Print Layout lays the document out, whatever view is showing: where
    /// page numbers stored in the document come from (#9871), since Web Layout, Draft and Outline
    /// have one continuous page. Showing hidden text or field codes is also a display choice
    /// (#9899). The view's own layout stays cached beside it.
    pub(crate) fn page_layout(&mut self) -> Arc<DocLayout> {
        let (mode, read_mode) = (self.view.mode, self.view.read_mode);
        (self.view.mode, self.view.read_mode) = (ViewMode::Print, false);
        let typing = self.typing_word();
        let l = self.layout_with_visibility(typing, (false, false));
        (self.view.mode, self.view.read_mode) = (mode, read_mode);
        l
    }

    /// Most recently computed layout for the current document revision, if any.
    pub(crate) fn cached_layout(&self) -> Option<&DocLayout> {
        self.layout.iter().flatten().find(|e| e.0.0 == self.rev).map(|e| &*e.5)
    }

    fn revision_layout_options(&self) -> LayoutOptions {
        LayoutOptions {
            hide_deleted: !self.view.show_markup,
            hide_marked: self.prefs.markup.hidden_deletions(),
            deletions_in_balloons: self.revisions_in_balloons(),
            ..LayoutOptions::default()
        }
    }

    /// Which tracked deletions the editor leaves out of this story.
    pub(crate) fn layout_hides_deleted(&self, story: StoryRef) -> HideDeleted {
        self.revision_layout_options().hides_deleted(story)
    }

    /// The view's options [`Session::layout`] lays the pages out with: the view, and the width
    /// and height of the page the continuous views lay out on.
    pub(crate) fn view_layout_options(&self) -> LayoutOptions {
        let mode = if self.view.read_mode { ViewMode::Read } else { self.view.mode };
        let width = match mode {
            ViewMode::Read => self.view.read_width,
            ViewMode::Web => self.view.web_width,
            _ => DRAFT_WIDTH,
        };
        let height = if self.view.read_mode { self.view.read_height } else { 0.0 };
        LayoutOptions { view: mode, web_width: width, read_height: height, ..LayoutOptions::default() }
    }
    /// [`Session::layout`] with `typing` as the word being typed.
    fn layout_with(&mut self, typing: Option<wordcraft_layout::TypingWord>) -> Arc<DocLayout> {
        let shown = (self.view.marks || self.prefs.marks.hidden, self.view.field_codes);
        self.layout_with_visibility(typing, shown)
    }

    fn layout_with_visibility(&mut self, typing: Option<wordcraft_layout::TypingWord>, shown: (bool, bool)) -> Arc<DocLayout> {
        let LayoutOptions { view: mode, web_width: width, read_height: height, .. } = self.view_layout_options();
        let spacing = if self.view.read_mode { self.view.read_line_spacing.map(f32::to_bits) } else { None };
        // Deletions in balloons depend on the view (the Comments pane, Read Mode, side by side), so
        // a view change that moves them in or out of the text lays it out again.
        let revisions = self.revision_layout_options();
        let deleted = (revisions.hide_deleted, revisions.hide_marked, revisions.deletions_in_balloons);
        let outline = (mode == ViewMode::Outline).then(|| self.view.outline.view());
        // A dictionary or Language pack installed, removed or edited (in this document's window or
        // any other) proofs it again, open or parked.
        let rev = (self.rev, wordcraft_proof::dictionary_generation());
        let (proofing, numeral) = (self.view.proofing, self.view.numeral);
        let fits = |e: &Option<LayoutEntry>| {
            e.as_ref().is_some_and(|(r, w, h, m, sp, _, pf, o, hd, n, t, sh)| {
                *r == rev
                    && (*w == width || mode == ViewMode::Print)
                    && *h == height
                    && *m == mode
                    && *sp == spacing
                    && *pf == proofing
                    && *n == numeral
                    && *hd == deleted
                    && *o == outline
                    && *t == typing
                    && *sh == shown
            })
        };
        if !fits(&self.layout[0]) && fits(&self.layout[1]) {
            self.layout.swap(0, 1);
        }
        if fits(&self.layout[0])
            && let Some(e) = &self.layout[0]
        {
            return e.5.clone();
        }
        let (fn_name, fn_path) = self.resolved_filenames();
        let (filename, filepath): (Option<Arc<str>>, Option<Arc<str>>) = (Some(Arc::from(fn_name.as_str())), Some(Arc::from(fn_path.as_str())));
        let opts = LayoutOptions {
            view: mode,
            web_width: width,
            read_height: height,
            read_line_spacing: spacing.map(f32::from_bits),
            show_hidden: shown.0,
            proofing: self.view.proofing,
            numeral: self.view.numeral.resolve(SYSTEM_LOCALE.get().map(String::as_str)),
            comment_balloons: false,
            field_codes: shown.1,
            outline: outline.clone(),
            proof: wordcraft_layout::ProofOptions { grammar: self.prefs.mark_grammar, spelling: self.prefs.spelling() },
            typing_word: typing,
            filename: filename.clone(),
            filepath: filepath.clone(),
            // The editor shows a body page reference as stored until fields are updated.
            output_page_refs: false,
            bookmark_error: None,
            ..revisions
        };
        let l = Arc::new(wordcraft_layout::layout(&self.doc, &mut self.cache, &opts));
        let [newest, _] = std::mem::take(&mut self.layout);
        // Only preserve the alternate layout slot for the current document revision (e.g. Print vs
        // Web/Draft toggling); a superseded revision can never hit `fits()` again and would keep an
        // obsolete DocLayout live in memory.
        let prev = newest.filter(|e| e.0 == rev);
        self.layout =
            [Some((rev, width, height, mode, spacing, l.clone(), self.view.proofing, outline, deleted, self.view.numeral, typing, shown)), prev];
        l
    }

    /// The recorded word while the caret and the word are as typing left them; else drops it.
    fn typing_word(&mut self) -> Option<wordcraft_layout::TypingWord> {
        let t = self.typing.as_ref()?;
        let p = if self.sel.is_collapsed() && self.sel.focus == t.at { self.doc.para_at(&t.at) } else { None };
        match p {
            Some(p) if typed_range(&p.text, t.at.off) == Some((t.start, t.end)) => {
                Some(wordcraft_layout::TypingWord { rev: p.rev, start: t.start, end: t.end })
            }
            _ => {
                self.typing = None;
                None
            }
        }
    }

    /// After a successful command: a `text.*` edit at the caret records the word being typed;
    /// any other caret move ends it.
    pub(super) fn note_typing(&mut self, id: &str, before: Option<&Document>, sel_before: &Selection) {
        let at = &self.sel.focus;
        let edited = || before.is_some_and(|d| d.para_at(at).map(|p| &p.text) != self.doc.para_at(at).map(|p| &p.text));
        if id.starts_with("text.") && edited() {
            self.typing = self.word_being_typed();
        } else if self.sel != *sel_before {
            self.typing = None;
        }
    }

    /// The word the collapsed caret ends or sits in, as [`TypedWord`].
    fn word_being_typed(&self) -> Option<TypedWord> {
        if !self.sel.is_collapsed() {
            return None;
        }
        let at = self.sel.focus.clone();
        let (start, end) = typed_range(&self.doc.para_at(&at)?.text, at.off)?;
        Some(TypedWord { at, start, end })
    }

    /// The page as command `id` would leave it, for a live preview (Insert › Table's grid, #3931):
    /// the command runs on a copy of the document, with this caret and view, and the copy is laid
    /// out. The copy comes back with its layout, which is drawn from it: the layout's paragraph
    /// paths name the copy's paragraphs, not this document's, and so is the copy's selection,
    /// which is where the caret would be. The document, the selection, the undo history and Repeat
    /// are untouched. `None` when the command fails or isn't allowed here.
    pub fn preview_layout(&mut self, id: &str, params: &Value) -> Option<(Document, Selection, Arc<DocLayout>)> {
        // The word being typed keeps going without a squiggle on the preview: the command moves
        // the copy's caret off it and may split its paragraph, so it is found again by its place.
        let typing = self.typing_word();
        let at = self.sel.focus.clone();
        let mut copy = Session::with_registry(self.doc.clone(), self.registry.clone());
        copy.sel = self.sel.clone();
        copy.column = self.column.clone();
        copy.widened = self.widened.clone();
        copy.view = self.view.clone();
        copy.page_hint = self.page_hint;
        copy.hf_section = self.hf_section;
        copy.prefs = self.prefs.clone();
        copy.path = self.path.clone();
        copy.file_name = self.file_name.clone();
        copy.author = self.author.clone();
        copy.last_highlight = self.last_highlight;
        copy.system_region = self.system_region.clone();
        copy.editing_lang = self.editing_lang.clone();
        // The copy shares the paragraph layouts, so only what the command changed is laid out.
        std::mem::swap(&mut copy.cache, &mut self.cache);
        let layout = copy.run(id, params).is_ok().then(|| {
            let typing = typing.and_then(|t| {
                let p = copy.doc.para_at(&at)?;
                (t.end <= p.len()).then_some(wordcraft_layout::TypingWord { rev: p.rev, ..t })
            });
            copy.layout_with(typing)
        });
        std::mem::swap(&mut copy.cache, &mut self.cache);
        layout.map(|l| (copy.doc, copy.sel, l))
    }

    /// A layout of the document as it would look with an input method's `preedit` composing at the
    /// caret: the text is inserted at the caret and underlined, so the text on its right reflows
    /// right instead of being covered by an on-screen composition overlay. The selection is a
    /// caret at the input method's cursor inside the composition (`cursor_chars`, counted in
    /// scalar values), which is where the candidate window and the blinking caret belong.
    ///
    /// Like [`Session::preview_layout`] this runs on a copy: the document, selection, undo history,
    /// IME receipts and typing word are untouched. `None` when a composition cannot be laid out
    /// here — inside an equation, on a control character, or at an invalid caret.
    pub fn ime_preview_layout(&mut self, preedit: &str, cursor_chars: usize) -> Option<(Document, Selection, Arc<DocLayout>)> {
        if preedit.is_empty() || self.math.is_some() || !self.sel.is_collapsed() {
            return None;
        }
        // A composition is one visible run of text. Control characters and the inline-object
        // marker cannot be laid out as such: fall back to the overlay rather than guess offsets.
        if preedit.chars().any(|c| c.is_control() || c == wordcraft_doc::para::OBJ) {
            return None;
        }
        let at = self.sel.focus.clone();
        let mut props = self.typing_props();
        props.underline = Some(wordcraft_doc::props::Underline::Single);
        let mut copy = Session::with_registry(self.doc.clone(), self.registry.clone());
        copy.sel = self.sel.clone();
        copy.column = self.column.clone();
        copy.widened = self.widened.clone();
        copy.view = self.view.clone();
        copy.prefs = self.prefs.clone();
        copy.path = self.path.clone();
        copy.file_name = self.file_name.clone();
        copy.author = self.author.clone();
        copy.last_highlight = self.last_highlight;
        copy.system_region = self.system_region.clone();
        copy.editing_lang = self.editing_lang.clone();
        // Share the paragraph layouts: only the paragraph holding the composition is laid out.
        std::mem::swap(&mut copy.cache, &mut self.cache);
        let built = (|| {
            let end = copy.doc.insert_text(&at, preedit, &props).ok()?;
            let chars = preedit.chars().count();
            let byte = preedit.char_indices().nth(cursor_chars.min(chars)).map(|(i, _)| i).unwrap_or(preedit.len());
            let off = at.off.saturating_add(byte).min(end.off);
            let focus = wordcraft_doc::Pos { off, ..at.clone() };
            if !copy.doc.para_at(&focus).is_some_and(|p| p.text.is_char_boundary(off)) {
                return None;
            }
            copy.sel = Selection::caret(focus);
            // The composition is a word being typed: no spelling squiggle under it (#1552).
            let rev = copy.doc.para_at(&at)?.rev;
            let typing = wordcraft_layout::TypingWord { rev, start: at.off, end: end.off };
            Some(copy.layout_with(Some(typing)))
        })();
        std::mem::swap(&mut copy.cache, &mut self.cache);
        built.map(|l| (copy.doc, copy.sel, l))
    }

    /// A layout for output (PDF, images, print): no proofing marks, print view, and page
    /// references in the body showing their bookmarks' pages, as Word prints them.
    pub fn export_layout(&self) -> Arc<DocLayout> {
        self.export_layout_with(false)
    }

    /// [`Session::export_layout`]; with `markup` (Print Markup) each page also has the markup
    /// area with the comments in balloons. Fields Word fills in for output show their fresh
    /// results ([`crate::cmd::references::output_fields`]).
    pub fn export_layout_with(&self, markup: bool) -> Arc<DocLayout> {
        self.output_layout(markup, false)
    }

    /// The layout a print job draws ([`Session::print_pdf`]): with `markup` as
    /// [`Session::export_layout_with`]; without it the final text, as Word's "No Markup", so tracked
    /// deletions, which the job doesn't draw, take no space either, whatever Track Changes
    /// Options say. Page images keep [`Session::export_layout_with`]: they always show markup.
    pub fn print_layout(&self, markup: bool) -> Arc<DocLayout> {
        self.output_layout(markup, !markup)
    }

    /// The print-view layout for output; `final_text` leaves tracked deletions out.
    fn output_layout(&self, markup: bool, final_text: bool) -> Arc<DocLayout> {
        let out = crate::cmd::references::output_fields(&self.doc);
        self.output_layout_of(out.as_ref().unwrap_or(&self.doc), markup, final_text)
    }

    /// [`Session::output_layout`] of `doc`, this document as it is output; `final_text` leaves tracked deletions out.
    pub(crate) fn output_layout_of(&self, doc: &Document, markup: bool, final_text: bool) -> Arc<DocLayout> {
        let (fn_name, fn_path) = self.resolved_filenames();
        let opts = LayoutOptions {
            view: ViewMode::Print,
            hide_deleted: final_text,
            comment_balloons: markup && self.prefs.markup.comments,
            // Deletions Track Changes Options mark Hidden take no space, as on screen.
            hide_marked: self.prefs.markup.hidden_deletions(),
            numeral: self.view.numeral.resolve(SYSTEM_LOCALE.get().map(String::as_str)),
            filename: Some(Arc::from(fn_name.as_str())),
            filepath: Some(Arc::from(fn_path.as_str())),
            output_page_refs: true,
            bookmark_error: crate::locale::bookmark_error(),
            ..Default::default()
        };
        Arc::new(wordcraft_layout::layout(doc, &mut LayoutCache::new(), &opts))
    }

    /// How wide a picture put in at `pos` may be, as Word fits an inserted or pasted picture
    /// (#5428): the room its paragraph's lines have (the width available to its widest laid-out line,
    /// so the paragraph's indents are already taken out; inside a table cell, the innermost cell's
    /// text area, nested tables included; a turned cell isn't measured and falls back to the
    /// column width), never wider than the column it is in, of its own section. The narrowest
    /// section's text width ([`crate::io::text_width`]) when `pos` isn't laid out. It is measured on the pages, whatever the view: Web Layout and Read Mode reflow the
    /// text to the window, and a picture put in there keeps the size it gets in the document.
    pub(crate) fn room_at(&mut self, pos: &wordcraft_doc::Pos) -> f32 {
        let first = crate::io::text_width(&self.doc);
        let l =
            if !self.view.read_mode && self.view.mode == ViewMode::Print { self.layout() } else { self.output_layout_of(&self.doc, false, false) };
        let Some((caret, page)) = l.caret_on(pos, self.page_hint).and_then(|c| Some((c, l.pages.get(c.page)?))) else { return first };
        // A page can hold several continuous sections: the body's own comes from the position.
        let at = match (pos.story, pos.path.0.first()) {
            (StoryRef::Body, Some(b)) => self.doc.section_index_of(*b as usize),
            _ => page.section,
        };
        let section = self.doc.sections().get(at).map(|(_, sp)| (*sp).clone());
        let column = match (&section, pos.story) {
            (Some(sp), StoryRef::Body) => {
                let boxes = sp.column_boxes();
                let x = caret.x - page.body.x;
                boxes.iter().find(|(cx, w)| x >= cx - 0.5 && x <= cx + w + 0.5).map_or_else(|| sp.text_width(), |(_, w)| *w)
            }
            (Some(sp), StoryRef::Part(_)) => sp.text_width(),
            (None, _) => first,
        };
        let lines = wordcraft_layout::hit::page_lines(page, pos.story)
            .iter()
            .filter(|h| *h.path == pos.path)
            .map(|h| h.right - h.left)
            .filter(|w| w.is_finite())
            .fold(0.0f32, f32::max);
        let room = if lines >= 1.0 { lines.min(column) } else { column };
        if room.is_finite() && room >= 1.0 { room } else { first }
    }

    /// Invalidate the cached layout (fonts changed etc.).
    pub fn relayout(&mut self) {
        self.layout = Default::default();
        self.cache.clear();
    }

    /// Set the language new documents are written in ([`Session::editing_lang`]; `None` or a
    /// malformed tag: US English). A document nobody has touched yet — untitled, unchanged, no
    /// undo steps, no text — switches too, so the blank document a session starts with follows
    /// the saved proofing default, or the interface language when none is saved. Nothing else
    /// changes and no undo step is added.
    pub fn set_editing_language(&mut self, tag: Option<&str>) {
        let tag = self
            .prefs
            .default_language
            .as_deref()
            .and_then(wordcraft_proof::lang::normalize_tag)
            .or_else(|| tag.and_then(wordcraft_proof::lang::normalize_tag));
        if self.editing_lang == tag {
            return;
        }
        self.editing_lang = tag;
        let untouched = self.path.is_none() && !self.dirty && self.history.is_empty() && self.redo.is_empty();
        if untouched && self.doc.plain_text(StoryRef::Body).trim().is_empty() && self.doc.paragraph_count() <= 1 {
            Arc::make_mut(&mut self.doc.styles).default_chr.lang = Some(self.editing_lang.clone().unwrap_or_else(|| "en-US".into()));
            self.rev = self.rev.wrapping_add(1);
            // Not an edit: the document is as untouched as it was.
            if self.made_rev == self.rev.wrapping_sub(1) {
                self.made_rev = self.rev;
            }
            self.relayout();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_drops_stale_revision_slot_but_keeps_same_revision_mode() {
        let _dict_guard = crate::custom_dict::dict_test_lock();
        let mut session = Session::new(Document::new());
        let first = session.layout();
        let first_weak = Arc::downgrade(&first);
        drop(first);

        // Switching view mode at the same revision keeps the prior layout in `layout[1]`.
        session.view.mode = ViewMode::Draft;
        let same_rev_other_mode = session.layout();
        assert!(first_weak.upgrade().is_some(), "same-revision alternate view mode stays cached");

        let draft_weak = Arc::downgrade(&same_rev_other_mode);
        drop(same_rev_other_mode);

        // Advancing `rev` makes earlier layouts unreachable: building the new layout must drop them.
        session.run("text.insert", &serde_json::json!({"text": "hello"})).expect("insert");
        let after_edit = session.layout();
        assert!(draft_weak.upgrade().is_none(), "superseded revision layout must be dropped");
        assert!(first_weak.upgrade().is_none(), "older revision layout must not remain live");
        drop(after_edit);
    }
}
