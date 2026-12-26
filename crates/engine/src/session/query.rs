use super::doc_state::{CellRange, EDIT_MARKS, Selection};
use super::{CharProps, Document, PartKind, Path, Pos, Session, StoryRef, ViewMode, untitled_name};

use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default)]
pub(super) struct TextBoxAnchorReads {
    last: Option<((u64, u64, u32, u64), Pos)>,
    mutating_command: bool,
}

struct TextBoxAnchorScope {
    reads: Arc<Mutex<Option<TextBoxAnchorReads>>>,
    previous: Option<TextBoxAnchorReads>,
}

impl Drop for TextBoxAnchorScope {
    fn drop(&mut self) {
        *self.reads.lock().unwrap_or_else(PoisonError::into_inner) = self.previous.take();
    }
}

struct TextBoxAnchorCommand {
    reads: Arc<Mutex<Option<TextBoxAnchorReads>>>,
    previous: bool,
}

impl Drop for TextBoxAnchorCommand {
    fn drop(&mut self) {
        if let Some(reads) = self.reads.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            reads.mutating_command = self.previous;
        }
    }
}

impl Session {
    /// Share successful anchor reads during one UI pass. Commands bypass these reads while they
    /// mutate so an edit followed by another query in the same dispatch sees the live document.
    pub fn reuse_text_box_anchors(&self) -> impl Drop + use<> {
        let reads = Arc::clone(&self.text_box_anchor_reads);
        let previous = reads.lock().unwrap_or_else(PoisonError::into_inner).replace(TextBoxAnchorReads::default());
        TextBoxAnchorScope { reads, previous }
    }

    pub(super) fn suspend_text_box_anchor_reuse_for_command(&self) -> impl Drop + use<> {
        let reads = Arc::clone(&self.text_box_anchor_reads);
        let previous = reads.lock().unwrap_or_else(PoisonError::into_inner).as_mut().is_some_and(|cache| {
            let previous = cache.mutating_command;
            cache.mutating_command = true;
            previous
        });
        TextBoxAnchorCommand { reads, previous }
    }

    pub(crate) fn text_box_anchor(&self, part: u32) -> Option<Pos> {
        let mut reads = self.text_box_anchor_reads.lock().unwrap_or_else(PoisonError::into_inner);
        let (Some(epoch), Some(cache)) = (self.text_box_anchor_epoch, reads.as_mut()) else {
            drop(reads);
            return self.doc.text_box_anchor(part);
        };
        if cache.mutating_command {
            drop(reads);
            return self.doc.text_box_anchor(part);
        }
        let key = (self.document_id(), self.rev(), part, epoch);
        if let Some((cached, pos)) = &cache.last
            && *cached == key
        {
            return Some(pos.clone());
        }
        let pos = self.doc.text_box_anchor(part)?;
        cache.last = Some((key, pos.clone()));
        Some(pos)
    }
    /// Remember the caret as the place of an edit, for Go Back. Edits in the same paragraph as
    /// the last one (typing on) update that place rather than adding one.
    pub(super) fn note_edit(&mut self) {
        let at = self.sel.focus.clone();
        match self.edit_marks.last_mut() {
            Some(last) if last.story == at.story && last.path == at.path => *last = at,
            _ => {
                self.edit_marks.push(at);
                if self.edit_marks.len() > EDIT_MARKS {
                    self.edit_marks.remove(0);
                }
            }
        }
        self.go_back_step = 0;
    }

    /// Go Back (Shift+F5): the next of the last edit places, most recent first, cycling; a place
    /// the caret is already at is skipped. `None` before any edit.
    pub fn go_back(&mut self) -> Option<Pos> {
        let n = self.edit_marks.len();
        for _ in 0..n {
            let i = n - 1 - self.go_back_step % n;
            self.go_back_step = self.go_back_step.wrapping_add(1);
            let Some(p) = self.edit_marks.get(i) else { continue };
            let p = self.doc.clamp(p);
            if p != self.sel.focus || n == 1 {
                return Some(p);
            }
        }
        self.edit_marks.last().map(|p| self.doc.clamp(p))
    }

    /// The line pieces of the current column selection, if there is one (the selection hasn't
    /// moved since the block was made).
    pub fn column_segments(&self) -> Option<&[(Pos, Pos)]> {
        // Cells that are one run of the text are an ordinary stream selection.
        self.column.as_ref().filter(|c| c.sel == self.sel && !c.cells.as_ref().is_some_and(|r| r.stream)).map(|c| c.segments.as_slice())
    }

    /// The whole table cells selected, if the selection is that (see [`CellRange`]).
    pub fn cell_range(&self) -> Option<&CellRange> {
        self.column.as_ref().filter(|c| c.sel == self.sel).and_then(|c| c.cells.as_ref())
    }

    /// The selection as it was made: where a drag, Shift+click or Shift+arrows started and where
    /// the caret went, even when Word's table rule widened it to whole cells or rows (`sel` holds
    /// those).
    pub fn sel_ends(&self) -> &Selection {
        self.widened.as_ref().filter(|w| w.sel == self.sel).map_or(&self.sel, |w| &w.ends)
    }

    pub fn selects_whole_story(&self) -> bool {
        let st = self.sel.focus.story;
        let (a, b) = self.sel.ordered();
        a == self.doc.start_of(st) && b == self.doc.end_of(st)
    }

    /// Whether the caret is in a header or footer.
    pub fn in_header_footer(&self) -> bool {
        let StoryRef::Part(id) = self.sel.focus.story else { return false };
        self.doc.parts.get(&id).is_some_and(|p| matches!(p.kind, PartKind::Header | PartKind::Footer))
    }

    /// Whether the active header/footer story is still referenced by at least one section.
    pub(crate) fn active_hf_referenced(&self) -> bool {
        let StoryRef::Part(id) = self.sel.focus.story else { return false };
        let Some(part) = self.doc.parts.get(&id) else { return false };
        let uses = |sec: &wordcraft_doc::SectionProps| match part.kind {
            PartKind::Header => [sec.headers.default, sec.headers.first, sec.headers.even].contains(&Some(id)),
            PartKind::Footer => [sec.footers.default, sec.footers.first, sec.footers.even].contains(&Some(id)),
            _ => false,
        };
        uses(&self.doc.last_section)
            || self
                .doc
                .para_paths(StoryRef::Body)
                .iter()
                .any(|path| self.doc.para(StoryRef::Body, path).and_then(|p| p.section.as_deref()).is_some_and(uses))
    }

    /// Exit header/footer editing to the saved body selection (or the start of the body).
    pub(crate) fn leave_detached_hf(&mut self) {
        self.hf_section = None;
        self.sel = self.hf_return.take().unwrap_or_else(|| Selection::caret(self.doc.start_of(StoryRef::Body)));
    }

    /// Document revision (bumped by every change).
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Which document is open (see `document_id`): lets a caller tell an edit from a replacement.
    pub fn document_id(&self) -> u64 {
        self.document_id
    }

    /// How many times the body was replaced under this [`Self::document_id`].
    ///
    /// Front ends use it as the body's IME replacement epoch and to tell a body swap from an
    /// ordinary edit; it advances for `document.setText`, a version restore, a compare and
    /// Undo/Redo, never for typing.
    pub fn ime_body_epoch(&self) -> u64 {
        self.ime_body_epoch
    }

    /// Note that a command replaced the document or its whole body under this document id.
    ///
    /// The counter fails closed: if it were ever exhausted (unreachable in practice), the
    /// document owner id advances too, so a cached IME context still cannot be reused.
    pub fn note_body_replaced(&mut self) {
        self.ime_body_epoch = match self.ime_body_epoch.checked_add(1) {
            Some(epoch) => epoch,
            None => {
                self.document_id = self.document_id.saturating_add(1);
                u64::MAX
            }
        };
    }

    /// How many times the save password changed ([`Session::note_password_change`]). A password
    /// change is part of what a save writes, but not a new revision of the text, so windows on the
    /// document keep their selections ([`Session::put_view`] checks only [`Session::rev`]).
    pub fn password_rev(&self) -> u64 {
        self.password_rev
    }

    /// Note that the save password changed: the document is unsaved, its text unchanged.
    pub fn note_password_change(&mut self) {
        self.password_rev = self.password_rev.wrapping_add(1);
        self.dirty = true;
    }

    pub fn touch(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        self.dirty = true;
    }

    /// Current Find result ranges, refreshed after edits without moving the selection or
    /// changing the document. Keep the original story even when the caret has moved elsewhere.
    pub fn find_results(&mut self) -> &[(Pos, Pos)] {
        if let Some((rev, story)) = self.find.results_revision
            && rev != self.rev
        {
            let mut found = crate::cmd::edit::search(self, story).unwrap_or_default();
            if let Some((a, b)) = &self.find.results_selection {
                found.retain(|(x, y)| x >= a && y <= b);
            }
            self.find.current = self.find.current.min(found.len().saturating_sub(1));
            self.find.results = found;
            self.find.results_revision = Some((self.rev, story));
        }
        &self.find.results
    }

    /// Move `results_selection` to follow an edit from `before` to `self.doc`, or clear the
    /// scoped results when the selection's range or story can no longer be tracked.
    pub(crate) fn adjust_results_selection(
        &mut self,
        before: &Document,
        sel_before: Option<&Selection>,
        sel_after: Option<&Selection>,
        bounds: Option<(Pos, Pos)>,
    ) {
        let Some((a, b)) = bounds else {
            return;
        };
        if self.find.results_selection.is_none() {
            return;
        }
        match adjust_selection_bounds(before, &self.doc, sel_before, sel_after, a, b) {
            Some(adjusted) => self.find.results_selection = Some(adjusted),
            None => self.find.clear_results(),
        }
    }

    /// Reading Highlight ranges for the current document (searched again after edits); empty when it's off.
    pub fn find_highlights(&mut self) -> &[(Pos, Pos)] {
        if !self.find.highlight {
            return &[];
        }
        if self.find.highlights.as_ref().is_none_or(|(r, _)| *r != self.rev) {
            let found = crate::cmd::edit::search(self, StoryRef::Body).unwrap_or_default();
            self.find.highlights = Some((self.rev, found));
        }
        self.find.highlights.as_ref().map(|(_, v)| v.as_slice()).unwrap_or(&[])
    }

    /// Whether the markup area beside the page can show balloons: markup shown in Print Layout
    /// (not Read Mode or pages side by side), comments not listed in the Comments pane instead,
    /// and Track Changes Options not set to show every revision inline.
    pub fn balloons_shown(&self) -> bool {
        let v = &self.view;
        v.show_markup
            && !v.comments_pane
            && !v.read_mode
            && !v.multi_page
            && v.mode == ViewMode::Print
            && self.prefs.markup.balloons != wordcraft_layout::display::BalloonMode::Inline
    }

    /// Show revisions in balloons, with the balloons on screen: tracked deletions in the body leave
    /// the text for balloons in the markup area. Where no balloons can be shown they stay inline,
    /// as in Word; so do deletions in headers, footers, notes and text boxes, which get no balloons.
    pub fn revisions_in_balloons(&self) -> bool {
        let m = &self.prefs.markup;
        self.balloons_shown() && m.balloons == wordcraft_layout::display::BalloonMode::Revisions && m.insertions_deletions
    }

    /// Initials for new comments: the ones set in File › Options, else the user name's.
    pub fn user_initials(&self) -> String {
        let set = self.initials.trim();
        if set.is_empty() { self.author.split_whitespace().filter_map(|w| w.chars().next()).collect() } else { set.to_string() }
    }

    /// The document's file name and full path for fields (`FILENAME`) and layout context.
    /// Returns `(filename, filepath)`. Unsaved documents with no explicit file name default
    /// consistently to their name, `("Document1", "Document1")` for the first. Document metadata title is never used
    /// as a filename fallback (#3449).
    pub fn resolved_filenames(&self) -> (String, String) {
        if let Some(path) = &self.path {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string_lossy().to_string());
            let full = path.to_string_lossy().to_string();
            (name, full)
        } else if let Some(name) = &self.file_name {
            (name.clone(), name.clone())
        } else {
            let name = untitled_name(self.untitled);
            (name.clone(), name)
        }
    }

    /// The region in effect (#838): the one the user chose ([`Prefs::region`]), else the
    /// system's.
    pub fn region(&self) -> wordcraft_geom::Region {
        match self.prefs.region.as_deref() {
            Some(tag) => wordcraft_geom::Region::from_tag(tag),
            None => self.system_region.clone(),
        }
    }

    /// The English of the region in effect (`en-GB` for a British region), or `None` when the
    /// region's language isn't English, it names no territory, or it is the United States (US
    /// English is the default anyway). An English interface writes new documents in it, as Word
    /// does on a British or Canadian system (#1045).
    pub fn region_english(&self) -> Option<String> {
        let r = self.region();
        (r.language == "en" && !r.territory.is_empty() && r.territory != "US")
            .then(|| format!("en-{}", r.territory))
            .and_then(|t| wordcraft_proof::lang::normalize_tag(&t))
    }

    /// The Spanish of the region in effect (`es-MX` on a Mexican system, `es-UY` on a Uruguayan
    /// one; the ISO 639-2 `spa` counts as Spanish), or Spain's (`es-ES`) when the region's
    /// language isn't Spanish or it names no territory. A Spanish interface writes new documents in it, so they are proofed in the
    /// writer's Spanish from the first word (#3360).
    pub fn region_spanish(&self) -> String {
        let r = self.region();
        (matches!(r.language.as_str(), "es" | "spa") && !r.territory.is_empty())
            .then(|| format!("es-{}", r.territory))
            .and_then(|t| wordcraft_proof::lang::normalize_tag(&t))
            .unwrap_or_else(|| "es-ES".into())
    }

    /// The unit rulers and dialogs show lengths in: the user's choice, else the region's.
    pub fn units(&self) -> wordcraft_geom::Unit {
        self.prefs.units.unwrap_or_else(|| self.region().units())
    }

    /// `pt` in [`Session::units`], written the region's way (`2,54 cm` in Poland).
    pub fn format_length(&self, pt: f32) -> String {
        self.region().format(self.units(), pt)
    }

    /// A built-in blank document on the region's paper: Letter in the US and other Letter
    /// regions, A4 elsewhere (#838). Margins stay 2.54 cm (1") all round. New documents come
    /// from [`Session::normal_document`], which starts here and applies the Normal template.
    pub(crate) fn blank_document(&self) -> Document {
        blank_document(&self.region())
    }

    /// The paragraph path the caret is in.
    pub fn caret_path(&self) -> &Path {
        &self.sel.focus.path
    }

    pub fn story(&self) -> StoryRef {
        self.sel.focus.story
    }

    /// Formatting typing would use at the caret: the caret's, except run direction. New text
    /// takes its direction from its own letters, as on screen, so Latin typed or inserted into
    /// reopened Hebrew isn't saved as right-to-left; the DOCX writer marks right-to-left pieces
    /// itself (#1543). The bidi language stays (it only applies to complex-script text).
    /// Over a selection, as in Word, typing takes the first selected character's formatting,
    /// whichever way the selection was made (#2879).
    pub fn typing_props(&self) -> CharProps {
        let (a, _) = self.sel.ordered();
        let first = match self.doc.para_at(&a) {
            Some(p) if self.waiting().is_none() && !self.sel.is_collapsed() && a.off < p.len() => Some(p.props_of_char(a.off)),
            _ => None,
        };
        let mut c = match first {
            Some(props) => {
                // The selection is replaced, so the new text isn't part of a link or a note number.
                let mut out = if props.link.is_some() { props.unlinked() } else { props.clone() };
                if matches!(out.style.as_deref(), Some("FootnoteReference" | "EndnoteReference")) {
                    out.style = None;
                }
                out
            }
            None => self.caret_props(),
        };
        c.rtl = None;
        c
    }

    /// The formatting waiting for the next typed text ([`Self::pending`]), unless Backspace
    /// carried it over at a place the caret has since left, or a selection now stands there:
    /// that formatting is for typing where the character was deleted only (#6518).
    pub fn waiting(&self) -> Option<&CharProps> {
        let p = self.pending.as_ref()?;
        match &self.pending_at {
            Some(at) if !self.sel.is_collapsed() || self.sel.focus != *at => None,
            _ => Some(p),
        }
    }

    /// Forget formatting Backspace carried over once it no longer applies ([`Self::waiting`]):
    /// whatever moved the caret or selected text — a paste, Find, Go To, a click — leaves the
    /// next typed text the formatting of where it lands, as in Word (#6518).
    pub(crate) fn drop_stale_carried(&mut self) {
        if self.pending.is_none() {
            self.pending_at = None;
        } else if self.pending_at.is_some() && self.waiting().is_none() {
            self.pending = None;
            self.pending_at = None;
        }
    }

    pub(crate) fn drop_stale_pronoun(&mut self) {
        if let Some(c) = self.autocap.as_mut() {
            c.drop_stale_pronoun(&self.sel);
            if c.is_empty() {
                self.autocap = None;
            }
        }
    }

    /// Move the caret or select text without a command, as a front end does for a right-click,
    /// a click into a header or a balloon. Formatting Backspace carried over stays only if the
    /// caret is still where the character was deleted: once it has been anywhere else, coming
    /// back does not bring it back (#6518). Assigning [`Self::sel`] directly skips this.
    pub fn set_selection(&mut self, sel: Selection) {
        // A click elsewhere ends the change Next / Previous Change selected, as a caret command
        // does: coming back to it is not navigating to it.
        if sel != self.sel {
            self.review_target = None;
        }
        self.sel = sel;
        self.drop_stale_carried();
        self.drop_stale_pronoun();
    }

    /// Drop formatting Backspace carried over, wherever the caret is: it is for typing, and a
    /// paste is not typing, so pasted text takes the formatting where it lands (#6518).
    pub(crate) fn forget_carried(&mut self) {
        if self.pending_at.take().is_some() {
            self.pending = None;
        }
    }

    /// The caret's formatting, as Reveal Formatting shows it.
    pub fn caret_props(&self) -> CharProps {
        if let Some(p) = self.waiting() {
            return p.clone();
        }
        let f = &self.sel.focus;
        let Some(p) = self.doc.para_at(f) else { return CharProps::default() };
        let props = p.props_at(f.off);
        // As in Word, text typed at either end of a hyperlink isn't part of it; only typing
        // inside the link extends it.
        let inside_link = props.link.is_some() && f.off > 0 && f.off < p.len() && p.props_of_char(f.off).link == props.link;
        // Text typed next to a symbol is in the text's font, not the symbol's (`w:sym`).
        let mut out = (if props.link.is_some() && !inside_link { props.unlinked() } else { props.clone() }).without_symbol();
        // A footnote or endnote number is raised by its character style; text typed after it is body text.
        if matches!(out.style.as_deref(), Some("FootnoteReference" | "EndnoteReference")) {
            out.style = None;
        }
        out
    }

    /// Words in the document, as the status bar shows them (see [`Prefs::count_notes`]).
    pub fn word_count(&self) -> usize {
        if self.prefs.count_notes { self.doc.word_count_including_notes() } else { self.doc.word_count() }
    }

    /// The stories the Word Count dialog and the status bar count: the body plus notes and text
    /// boxes when [`Prefs::count_notes`] is on ([`Document::counted_stories`]).
    pub fn counted_stories(&self) -> Vec<StoryRef> {
        if self.prefs.count_notes { self.doc.counted_stories() } else { vec![StoryRef::Body] }
    }

    /// The whole document's text the counts cover (#2797): the stories [`Session::counted_stories`]
    /// names, joined with paragraph breaks, as the Word Count dialog counts them.
    pub fn counted_text(&self) -> String {
        self.counted_stories().iter().map(|st| self.doc.plain_text(*st)).collect::<Vec<_>>().join("\n")
    }

    /// Selected plain text.
    pub fn selected_text(&self) -> String {
        // A column block or whole cells that aren't one run of the text: each piece's own text,
        // a line each, so the status bar and Word Count count those cells only.
        if let Some(segs) = self.column_segments() {
            return segs.iter().map(|(a, b)| self.doc.copy_range(a.min(b), a.max(b)).plain_text()).collect::<Vec<_>>().join("\n");
        }
        let (a, b) = self.sel.ordered();
        self.doc.copy_range(&a, &b).plain_text()
    }

    /// The selected text as a copy puts it on the clipboard: [`Session::selected_text`]'s pieces
    /// with symbol-font characters (Wingdings…) as their Unicode equivalents
    /// ([`wordcraft_doc::Fragment::clipboard_text`]).
    pub fn selected_clipboard_text(&self) -> String {
        if let Some(segs) = self.column_segments() {
            return segs.iter().map(|(a, b)| self.doc.copy_range(a.min(b), a.max(b)).clipboard_text()).collect::<Vec<_>>().join("\n");
        }
        let (a, b) = self.sel.ordered();
        self.doc.copy_range(&a, &b).clipboard_text()
    }
}

/// A new blank document on `region`'s paper (see [`Session::blank_document`]).
pub(crate) fn blank_document(region: &wordcraft_geom::Region) -> Document {
    let mut d = Document::new();
    let (_, w, h) = region.paper();
    d.last_section.page_w = w;
    d.last_section.page_h = h;
    d
}

fn adjust_selection_bounds(
    before: &Document,
    after: &Document,
    sel_before: Option<&Selection>,
    sel_after: Option<&Selection>,
    a: Pos,
    b: Pos,
) -> Option<(Pos, Pos)> {
    let story = a.story;
    if b.story != story {
        return None;
    }
    let before_blocks = before.story(story)?;
    let after_blocks = after.story(story)?;
    let hint = edit_hint(story, sel_before, sel_after);
    let (a_path, a_off) = adjust_pos_in_blocks(before_blocks, after_blocks, &a.path.0, a.off, false, hint.as_ref())?;
    let (b_path, b_off) = adjust_pos_in_blocks(before_blocks, after_blocks, &b.path.0, b.off, true, hint.as_ref())?;
    let na = Pos { story, path: Path(a_path), off: a_off };
    let nb = Pos { story, path: Path(b_path), off: b_off };
    (na < nb).then_some((na, nb))
}

struct EditHint<'a> {
    before_path: &'a [u32],
    after_path: &'a [u32],
    off: usize,
}

fn edit_hint<'a>(story: StoryRef, sel_before: Option<&'a Selection>, sel_after: Option<&'a Selection>) -> Option<EditHint<'a>> {
    let (sb, sa) = (sel_before?, sel_after?);
    if sb.focus.story != story || sa.focus.story != story {
        return None;
    }
    let (sb_a, _) = sb.ordered();
    let (sa_a, _) = sa.ordered();
    // Only use a single-paragraph offset hint when both selections start in the same story.
    let before_path = if sb.anchor <= sb.focus { &sb.anchor.path.0 } else { &sb.focus.path.0 };
    let after_path = if sa.anchor <= sa.focus { &sa.anchor.path.0 } else { &sa.focus.path.0 };
    Some(EditHint { before_path, after_path, off: sb_a.off.min(sa_a.off) })
}

fn common_span_with<T>(
    before: &[T],
    after: &[T],
    hint_cap: Option<usize>,
    ptr_eq: impl Fn(&T, &T) -> bool,
    eq: impl Fn(&T, &T) -> bool,
) -> Option<(usize, usize)> {
    if before.len() == after.len() && before.iter().zip(after.iter()).all(|(a, b)| ptr_eq(a, b) || eq(a, b)) {
        return Some((before.len(), 0));
    }
    let cap = hint_cap.unwrap_or(usize::MAX);
    let mut prefix = 0;
    for (i, (a, b)) in before.iter().zip(after.iter()).enumerate() {
        if ptr_eq(a, b) || (i < cap && eq(a, b)) {
            prefix += 1;
        } else {
            break;
        }
    }
    let max_suffix = (before.len() - prefix).min(after.len() - prefix);
    let suffix = before[before.len() - max_suffix..]
        .iter()
        .rev()
        .zip(after[after.len() - max_suffix..].iter().rev())
        .take_while(|(a, b)| ptr_eq(a, b) || eq(a, b))
        .count();
    if hint_cap.is_none() {
        let p_ptr = before.iter().zip(after.iter()).take_while(|(a, b)| ptr_eq(a, b)).count();
        if prefix > p_ptr {
            let s_max = before.iter().rev().zip(after.iter().rev()).take_while(|(a, b)| ptr_eq(a, b) || eq(a, b)).count();
            if prefix + s_max > before.len().min(after.len()) {
                return None;
            }
        }
    }
    Some((prefix, suffix))
}

fn cell_blocks_ptr_eq(a: &wordcraft_doc::Cell, b: &wordcraft_doc::Cell) -> bool {
    a.blocks.len() == b.blocks.len() && a.blocks.iter().zip(b.blocks.iter()).all(|(x, y)| std::sync::Arc::ptr_eq(x, y))
}

fn cell_blocks_eq(a: &wordcraft_doc::Cell, b: &wordcraft_doc::Cell) -> bool {
    a.blocks.len() == b.blocks.len() && a.blocks.iter().zip(b.blocks.iter()).all(|(x, y)| std::sync::Arc::ptr_eq(x, y) || x == y)
}

fn adjust_pos_in_blocks(
    before: &[std::sync::Arc<wordcraft_doc::Block>],
    after: &[std::sync::Arc<wordcraft_doc::Block>],
    path: &[u32],
    off: usize,
    is_end: bool,
    hint: Option<&EditHint<'_>>,
) -> Option<(Vec<u32>, usize)> {
    let hint_cap = hint.and_then(|h| match (h.before_path.first(), h.after_path.first()) {
        (Some(&b), Some(&a)) => Some(b.min(a) as usize),
        _ => None,
    });
    let (prefix, suffix) = common_span_with(before, after, hint_cap, std::sync::Arc::ptr_eq, |a, b| a == b)?;
    if prefix == before.len() && prefix == after.len() {
        return Some((path.to_vec(), off));
    }
    let b_start = prefix;
    let b_end = before.len() - suffix;
    let a_start = prefix;
    let a_end = after.len() - suffix;
    let idx = *path.first()? as usize;
    if idx < b_start {
        return Some((path.to_vec(), off));
    }
    if idx >= b_end {
        let delta = after.len() as isize - before.len() as isize;
        let mut out = path.to_vec();
        out[0] = (idx as isize + delta) as u32;
        return Some((out, off));
    }
    let b_span = b_end - b_start;
    let a_span = a_end - a_start;
    if b_span == 1 && a_span == 1 {
        match (before[b_start].as_ref(), after[a_start].as_ref()) {
            (wordcraft_doc::Block::Para(pb), wordcraft_doc::Block::Para(pa)) if path.len() == 1 => {
                let hint_off = hint.filter(|h| h.before_path == path && h.after_path == [a_start as u32]).map(|h| h.off);
                let new_off = adjust_offset(&pb.text, &pa.text, off, is_end, hint_off)?;
                Some((vec![a_start as u32], new_off))
            }
            (wordcraft_doc::Block::Table(tb), wordcraft_doc::Block::Table(ta)) if path.len() >= 4 => {
                let row = path[1] as usize;
                let cell = path[2] as usize;
                let row_cap = hint.and_then(|h| {
                    (h.before_path.len() >= 4 && h.after_path.len() >= 4 && h.before_path[0] == path[0] && h.after_path[0] == a_start as u32)
                        .then(|| h.before_path[1].min(h.after_path[1]) as usize)
                });
                let (r_prefix, r_suffix) = common_span_with(&tb.rows, &ta.rows, row_cap, |_, _| false, |a, b| a == b)?;
                let rb_end = tb.rows.len() - r_suffix;
                let ra_end = ta.rows.len() - r_suffix;
                if row < r_prefix {
                    let mut out = path.to_vec();
                    out[0] = a_start as u32;
                    return Some((out, off));
                }
                if row >= rb_end {
                    let delta = ta.rows.len() as isize - tb.rows.len() as isize;
                    let mut out = path.to_vec();
                    out[0] = a_start as u32;
                    out[1] = (row as isize + delta) as u32;
                    return Some((out, off));
                }
                if rb_end - r_prefix == 1 && ra_end - r_prefix == 1 {
                    let cb = &tb.rows[row].cells;
                    let ca = &ta.rows[row].cells;
                    let cell_cap = hint.and_then(|h| {
                        (h.before_path.len() >= 4
                            && h.after_path.len() >= 4
                            && h.before_path[0] == path[0]
                            && h.after_path[0] == a_start as u32
                            && h.before_path[1] == row as u32
                            && h.after_path[1] == row as u32)
                            .then(|| h.before_path[2].min(h.after_path[2]) as usize)
                    });
                    let (c_prefix, c_suffix) = common_span_with(cb, ca, cell_cap, cell_blocks_ptr_eq, cell_blocks_eq)?;
                    let cb_end = cb.len() - c_suffix;
                    let ca_end = ca.len() - c_suffix;
                    if cell < c_prefix {
                        let mut out = path.to_vec();
                        out[0] = a_start as u32;
                        return Some((out, off));
                    }
                    if cell >= cb_end {
                        let delta = ca.len() as isize - cb.len() as isize;
                        let mut out = path.to_vec();
                        out[0] = a_start as u32;
                        out[2] = (cell as isize + delta) as u32;
                        return Some((out, off));
                    }
                    if cb_end - c_prefix == 1 && ca_end - c_prefix == 1 {
                        let child_hint = hint.and_then(|h| {
                            (h.before_path.len() >= 4
                                && h.after_path.len() >= 4
                                && h.before_path[0] == path[0]
                                && h.after_path[0] == a_start as u32
                                && h.before_path[1] == row as u32
                                && h.after_path[1] == row as u32
                                && h.before_path[2] == cell as u32
                                && h.after_path[2] == c_prefix as u32)
                                .then(|| EditHint { before_path: &h.before_path[3..], after_path: &h.after_path[3..], off: h.off })
                        });
                        let (sub_path, new_off) =
                            adjust_pos_in_blocks(&cb[cell].blocks, &ca[c_prefix].blocks, &path[3..], off, is_end, child_hint.as_ref())?;
                        let mut out = Vec::with_capacity(3 + sub_path.len());
                        out.extend_from_slice(&[a_start as u32, row as u32, c_prefix as u32]);
                        out.extend(sub_path);
                        return Some((out, new_off));
                    }
                }
                None
            }
            _ => None,
        }
    } else if b_span == 1 && a_span == 2 && path.len() == 1 {
        let (Some(pb), Some(pa0), Some(pa1)) = (before[b_start].as_para(), after[a_start].as_para(), after[a_start + 1].as_para()) else {
            return None;
        };
        let split = pa0.text.len();
        if pb.text.len() == split + pa1.text.len() && pb.text.starts_with(&pa0.text) && pb.text.ends_with(&pa1.text) {
            if off < split || (off == split && is_end) { Some((vec![a_start as u32], off)) } else { Some((vec![(a_start + 1) as u32], off - split)) }
        } else {
            None
        }
    } else if b_span == 2 && a_span == 1 && path.len() == 1 {
        let (Some(pb0), Some(pb1), Some(pa)) = (before[b_start].as_para(), before[b_start + 1].as_para(), after[a_start].as_para()) else {
            return None;
        };
        if pa.text.len() == pb0.text.len() + pb1.text.len() && pa.text.starts_with(&pb0.text) && pa.text.ends_with(&pb1.text) {
            let new_off = if idx == b_start { off } else { pb0.text.len() + off };
            Some((vec![a_start as u32], new_off))
        } else {
            None
        }
    } else {
        None
    }
}

fn common_char_prefix(a: &str, b: &str) -> usize {
    let mut n = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(n) || !b.is_char_boundary(n) {
        n -= 1;
    }
    n
}

fn common_char_suffix(a: &str, b: &str) -> usize {
    let mut n = a.bytes().rev().zip(b.bytes().rev()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(a.len() - n) || !b.is_char_boundary(b.len() - n) {
        n -= 1;
    }
    n
}

fn adjust_offset(before: &str, after: &str, off: usize, is_end: bool, hint_off: Option<usize>) -> Option<usize> {
    if before == after {
        return Some(off);
    }
    let p_full = common_char_prefix(before, after);
    let s_full = common_char_suffix(&before[p_full..], &after[p_full..]);
    let (prefix, suffix) = match hint_off {
        Some(h) if h < p_full && before.is_char_boundary(h) && after.is_char_boundary(h) => {
            let s_hint = common_char_suffix(&before[h..], &after[h..]);
            if s_hint > s_full { (h, s_hint) } else { (p_full, s_full) }
        }
        Some(_) => (p_full, s_full),
        None => {
            let s_max = common_char_suffix(before, after);
            if p_full + s_max > before.len().min(after.len()) {
                let min_p = before.len().min(after.len()) - s_max;
                if off >= min_p && off <= before.len() - s_full {
                    return None;
                }
            }
            (p_full, s_full)
        }
    };
    let tb_start = prefix;
    let tb_end = before.len() - suffix;
    let ta_start = prefix;
    let ta_end = after.len() - suffix;
    let delta = after.len() as isize - before.len() as isize;
    let mapped = if off < tb_start {
        off
    } else if off > tb_end {
        (off as isize + delta) as usize
    } else if tb_start < tb_end && off == tb_start {
        ta_start
    } else if (tb_start < tb_end && off == tb_end) || !is_end {
        ta_end
    } else {
        ta_start
    };
    Some(mapped)
}

#[cfg(test)]
mod text_box_anchor_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mutating_command_reads_anchor_again_after_body_edit_before_touch() {
        let mut session = Session::new(Document::from_text("Body"));
        let result = session.run("insert.textBox", &json!({"text": "Box"})).unwrap();
        let part = u32::try_from(result["story"].as_u64().unwrap()).unwrap();
        let _ribbon = session.reuse_text_box_anchors();
        let before = session.text_box_anchor(part).unwrap();
        let rev = session.rev();
        session.registry = Arc::new(crate::Registry::new(vec![crate::CommandSpec::new(
            "test.editAndQueryTextBoxAnchor",
            "Edit and query text box anchor",
            "Test",
            |session, params| {
                let part = u32::try_from(params["part"].as_u64().unwrap()).unwrap();
                let before = session.text_box_anchor(part).unwrap();
                let rev = session.rev();
                session.doc.insert_text(&Pos::body(0, 0), "changed ", &CharProps::default()).unwrap();
                let after = session.text_box_anchor(part).unwrap();
                assert_ne!(after, before);
                assert_eq!(session.rev(), rev);
                Ok(json!({"anchor": after}))
            },
        )]));
        let result = session.run("test.editAndQueryTextBoxAnchor", &json!({"part": part})).unwrap();
        assert_ne!(result["anchor"], serde_json::to_value(&before).unwrap());
        assert_ne!(session.rev(), rev);
        let after = session.text_box_anchor(part).unwrap();
        assert_ne!(after, before);
        assert_eq!(result["anchor"], serde_json::to_value(&after).unwrap());
    }
}

#[cfg(test)]
mod text_box_anchor_rollback_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scoped_text_box_anchors_refresh_after_rollback_and_revision_reuse() {
        let mut session = Session::new(Document::from_text("Body"));
        let info = session.run("insert.textBox", &json!({"text": "Box"})).unwrap();
        let part = u32::try_from(info["story"].as_u64().unwrap()).unwrap();
        let saved_doc = session.doc.clone();
        let saved_rev = session.rev();
        let start = Pos::body(0, 0);
        let props = CharProps::default();
        let _outer = session.reuse_text_box_anchors();
        session.doc.insert_text(&start, "discarded ", &props).unwrap();
        session.touch();
        let temporary_rev = session.rev();
        let stale = session.text_box_anchor(part).unwrap();
        let inner = session.reuse_text_box_anchors();
        assert_eq!(session.text_box_anchor(part).as_ref(), Some(&stale));
        session.doc = saved_doc;
        session.restore_rev(saved_rev);
        session.doc.insert_text(&start, "kept ", &props).unwrap();
        session.touch();
        assert_eq!(session.rev(), temporary_rev);
        let fresh = session.doc.text_box_anchor(part).unwrap();
        assert_ne!(fresh, stale);
        assert_eq!(session.text_box_anchor(part).as_ref(), Some(&fresh));
        drop(inner);
        assert_eq!(session.text_box_anchor(part), Some(fresh));
    }
}
