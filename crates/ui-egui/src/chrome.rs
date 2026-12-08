//! Title bar (Quick Access Toolbar, title, search, account) and status bar, on the framework's parts.
//!
//! The framework draws the bars; this module keeps the rules the app owns: which commands the Quick Access
//! Toolbar holds, when AutoSave can switch on and what the status bar says.

use crate::{StatusCount, StatusCounts, WordApp};

pub(crate) mod screen_bar;
pub(crate) mod search;
pub(crate) mod status_bar;
pub(crate) mod title_bar;

/// The open state of every popup the title bar and status bar own, and how their controls fit the window. Kept on
/// the window state so a popup stays open across passes.
#[derive(Default)]
pub(crate) struct ChromeOpen {
    /// The Undo drop-down.
    pub(crate) undo: bool,
    /// The actions marked in the open Undo drop-down; back to none whenever the drop-down is closed.
    pub(crate) undo_mark: craft::ui::list::UndoMark,
    /// The rows and mark the Undo drop-down had when it closed, drawn through its exit fade: a pick has already
    /// undone those steps, so the live history would empty the list as it fades (#8141).
    pub(crate) undo_closing: Option<(Vec<String>, craft::ui::list::UndoMark)>,
    /// The command search.
    pub(crate) search: bool,
    /// How the title bar's controls at the end fit the room the leading controls leave them.
    pub(crate) title_fit: Fit,
    /// How the status bar's controls fit the room the page leaves them.
    pub(crate) status_fit: Fit,
    /// Cached word count `(document_id, count_key, words)` for [`StatusCount::Words`] so typing
    /// avoids full-document text extraction and character scans.
    pub(crate) status_words: Option<(u64, u64, usize)>,
    /// Cached ribbon output for `keytips::show` when the ribbon slot replays via `MemoView`.
    pub(crate) last_ribbon: Option<craft::menu::RibbonOutput<String>>,
    /// True while a ribbon context menu is held open so `ribbon_slot_version` advances each frame
    /// (keeping `MemoView` mounted with the same `Id` while bypassing replay so `HeldMenu.frame` stays fresh).
    pub(crate) ribbon_context_menu: bool,
    /// Per-frame counter bumped in `paint_window` while [`ChromeOpen::ribbon_context_menu`] is true.
    pub(crate) ribbon_context_menu_tick: u64,
    /// Per-frame counter bumped in `paint_window` while keyboard focus sits outside the document canvas,
    /// keeping `MemoView` mounted with the same `Id` while preventing stale focus/tooltip replay.
    pub(crate) focus_tick: u64,
    /// The laid-out page count, read in `paint_window` before the slots are versioned. Every layout input
    /// that does not bump `rev` (markup display, Read Mode sizing, hidden text) changes it, so the status
    /// bar's "Page x of y" replays only while it is current.
    pub(crate) page_total: usize,
}

/// The steps a bar's group of controls takes in a narrow window, from the fullest to the most compact.
pub(crate) const FIT_STEPS: usize = 3;

/// How a bar's group of controls fits a narrow window (#5886): the width each of its [`FIT_STEPS`] steps measured
/// when last shown, and the room the rest of the bar left it in the last pass. A framework bar gives its end region the
/// width it measures and narrows nothing in it, so the group gives way itself: it shows the fullest step that fits.
/// A step not measured yet is tried, so a new window settles within a few passes; the widths don't depend on the
/// room, so a resize picks the step at once.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Fit {
    widths: [Option<f32>; FIT_STEPS],
    room: Option<f32>,
}

impl Fit {
    /// The step to show: the fullest one whose width fits the room, or one not measured yet before it; the most compact
    /// when none fits. The fullest while the room isn't known.
    pub(crate) fn step(&self) -> usize {
        let Some(room) = self.room else { return 0 };
        for (step, width) in self.widths.iter().enumerate() {
            match width {
                None => return step,
                Some(w) if *w <= room + 0.5 => return step,
                Some(_) => {}
            }
        }
        FIT_STEPS - 1
    }

    /// Notes the width `step` took and the room the group had in this pass; true when either changed, so the next pass
    /// may pick another step. A step whose width changed (the language, the interface size) forgets the others' widths,
    /// which are measured again.
    pub(crate) fn note(&mut self, step: usize, width: f32, room: f32) -> bool {
        let (width, room) = (width.max(0.0), room.max(0.0));
        if !width.is_finite() || !room.is_finite() {
            return false;
        }
        let mut changed = self.room.is_none_or(|r| (r - room).abs() > 0.5);
        self.room = Some(room);
        let Some(slot) = self.widths.get_mut(step) else { return changed };
        if slot.is_none_or(|w| (w - width).abs() > 0.5) {
            if slot.is_some() {
                self.widths = [None; FIT_STEPS];
            }
            if let Some(slot) = self.widths.get_mut(step) {
                *slot = Some(width);
            }
            changed = true;
        }
        changed
    }
}

/// The smallest rect holding every rect of `rects` that has an area; `None` when none has.
pub(crate) fn union(rects: impl IntoIterator<Item = egui::Rect>) -> Option<egui::Rect> {
    rects.into_iter().filter(|r| r.is_positive()).reduce(|a, b| a.union(b))
}

/// The direction the interface flows in, for the text that carries a file name or path.
pub(crate) fn interface_direction() -> craft::i18n::Direction {
    if crate::i18n::current().rtl() { craft::i18n::Direction::Rtl } else { craft::i18n::Direction::Ltr }
}

/// Why the caret's language isn't spell-checked (dictionary unreadable or missing), if it isn't.
pub(crate) fn dictionary_problem(lang: &str, unreadable: &Option<(std::path::PathBuf, String)>, missing: Option<&str>) -> Option<String> {
    match (unreadable, missing) {
        (Some((file, reason)), _) => Some(crate::i18n::fmt(
            tl!("The spelling dictionary for {language} couldn't be read, so it isn't checked. File: {file}. Reason: {reason}"),
            &[("language", lang), ("file", &craft::i18n::path(&file.to_string_lossy(), interface_direction())), ("reason", reason)],
        )),
        (None, Some(name)) => Some(crate::i18n::fmt(
            tl!(
                "No spelling dictionary for {language} is installed, so it isn't checked. WordCraft looks for the Hunspell dictionary {name} in the WORDCRAFT_DICTIONARIES folder and in the usual system locations."
            ),
            &[("language", lang), ("name", name)],
        )),
        (None, None) => None,
    }
}

/// Commands the Quick Access Toolbar's menu offers to show or hide with one click (#376).
pub(super) const QAT_MENU: [&str; 10] =
    ["file.new", "file.open", "file.save", "file.print", "edit.undo", "edit.redo", "edit.repeat", "review.spelling", "view.readMode", "insert.table"];

/// Match the toolbar's enabled state for keyboard activation too.
pub(crate) fn qat_enabled(ctx: &egui::Context, app: &WordApp, id: &str) -> bool {
    match id {
        // In the Markdown Source pane Undo and Redo are the field's own typing history (S-L187), which the
        // runtime resolves; the session's steps are not what they act on.
        "edit.undo" | "edit.redo" if app.session.md_source.is_some() => {
            craft::ui::runtime::commands::resolve(ctx, craft::keymap::CommandRef::new(id)).enabled
        }
        "edit.undo" => app.session.can_undo(),
        "edit.redo" => app.session.can_redo(),
        "file.save" => app.has_document(),
        _ => craft::ui::runtime::commands::resolve(ctx, craft::keymap::CommandRef::new(id)).enabled,
    }
}

/// The Undo list's rows, newest first: each step named as the Undo button's tooltip names it.
pub(crate) fn undo_list_rows(app: &WordApp) -> Vec<String> {
    app.session.undo_history().into_iter().map(|l| tl!(l).to_string()).collect()
}

/// What fills the screen (#1678): the usual window, Focus (the document on black, a slim bar to
/// drop the ribbon down) or Full Screen (the pages alone, a slim bar with Search). Both of the
/// latter take the whole screen and hide the title bar, ribbon, status bar, panes and rulers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Normal,
    Focus,
    FullScreen,
}

impl Screen {
    pub fn of(v: &wordcraft_engine::ViewState) -> Self {
        if v.focus_mode {
            Screen::Focus
        } else if v.full_screen_view {
            Screen::FullScreen
        } else {
            Screen::Normal
        }
    }

    /// The command that leaves this screen, if it isn't the usual window.
    pub fn exit_command(self) -> Option<&'static str> {
        match self {
            Screen::Normal => None,
            Screen::Focus => Some("view.focus"),
            Screen::FullScreen => Some("view.fullScreenView"),
        }
    }

    /// The shell's screen mode for the view: Focus, Immersive (Full Screen View), Full Screen With Menu
    /// Bar, else Standard.
    pub fn mode(v: &wordcraft_engine::ViewState) -> craft::ui::shell::ScreenMode {
        use craft::ui::shell::ScreenMode;
        if v.focus_mode {
            ScreenMode::Focus
        } else if v.full_screen_view {
            ScreenMode::Immersive
        } else if v.full_screen {
            ScreenMode::FullScreenWithMenuBar
        } else {
            ScreenMode::Standard
        }
    }
}

/// One selection count per document revision, selection and status-bar unit
/// ([`crate::StatusCount`]), including paragraphs too large for the shared paragraph
/// cache. Keep this with each window's UI.
#[derive(Default)]
pub(crate) struct SelectedWordCount {
    cached: Option<(SelectionCountKey, usize)>,
    #[cfg(test)]
    computations: usize,
}
struct SelectionCountKey {
    document: u64,
    revision: u64,
    selection: wordcraft_engine::Selection,
    unit: crate::StatusCount,
    // Column blocks and noncontiguous table selections can have the same corners
    // but select different text. Compare their actual pieces without extracting it.
    segments: Option<Vec<(wordcraft_doc::Pos, wordcraft_doc::Pos)>>,
}
impl SelectedWordCount {
    fn get(&mut self, session: &wordcraft_engine::Session, unit: crate::StatusCount) -> usize {
        let id = session.document_id();
        let rev = session.rev();
        if let Some((key, count)) = &self.cached
            && key.document == id
            && key.revision == rev
            && key.selection == session.sel
            && key.unit == unit
            && key.segments.as_deref() == session.column_segments()
        {
            return *count;
        }
        let count = crate::count_in_unit(&session.selected_text(), unit);
        let key = SelectionCountKey {
            document: id,
            revision: rev,
            selection: session.sel.clone(),
            unit,
            segments: session.column_segments().map(<[_]>::to_vec),
        };
        self.cached = Some((key, count));
        #[cfg(test)]
        {
            self.computations += 1;
        }
        count
    }
}
/// [`WordApp::cached_missing_fonts`]: the list, and the warnings by font key.
pub type MissingFontsCache =
    (std::sync::Arc<Vec<wordcraft_engine::cmd::font::MissingFont>>, std::sync::Arc<std::collections::HashMap<String, String>>);

/// [`WordApp::missing_fonts`]: the layout the list was read from, and the list.
pub type MissingFontsMemo = (std::sync::Weak<wordcraft_layout::DocLayout>, MissingFontsCache);

impl WordApp {
    /// [`wordcraft_engine::cmd::font::missing_fonts`] for `layout`, and the font box's warnings
    /// by [`font_key`](wordcraft_engine::cmd::font::font_key) (the layout-changing ones, with the
    /// faces drawn instead), read again only when the document is laid out again (adding or
    /// removing a font lays it out again).
    pub fn cached_missing_fonts(&mut self, layout: &std::sync::Arc<wordcraft_layout::DocLayout>) -> MissingFontsCache {
        if !self.missing_fonts.0.upgrade().is_some_and(|seen| std::sync::Arc::ptr_eq(&seen, layout)) {
            let found = wordcraft_engine::cmd::font::missing_fonts(&self.session.doc, layout);
            let warnings = found
                .iter()
                .filter(|f| !f.metric_compatible)
                .map(|f| (wordcraft_engine::cmd::font::font_key(&f.font), f.shown_as.join(", ")))
                .collect();
            self.missing_fonts = (std::sync::Arc::downgrade(layout), (std::sync::Arc::new(found), std::sync::Arc::new(warnings)));
        }
        self.missing_fonts.1.clone()
    }

    /// The font box's warning for `font` (a stored name): the faces its text is drawn in
    /// instead, when the status bar lists it as missing and changing the layout. Read from the
    /// same list as the status bar, so the two never disagree. At a collapsed caret, where the
    /// box shows the font typing will use (an empty paragraph's, or one just picked at the end
    /// of a line), the substitute layout will draw it in is named instead.
    pub fn font_box_warning(&mut self, font: &str) -> Option<String> {
        let ahead = self.session.sel.is_collapsed();
        self.font_box_warning_or(font, ahead, |doc| wordcraft_engine::cmd::font::shown_as(doc, font))
    }

    /// The Font dialog's font box's warning for `font`, the font OK applies: from the status
    /// bar's list, else the substitute layout will draw it in, whatever is selected, as no text
    /// may show the font yet.
    pub fn font_dialog_warning(&mut self, font: &str) -> Option<String> {
        self.font_box_warning_or(font, true, |doc| wordcraft_engine::cmd::font::shown_as(doc, font))
    }

    /// The Font dialog's Asian text font box's warning for `font_ea` (the Latin text font being
    /// `font`): the face layout draws Chinese, Japanese and Korean text in when `font_ea` is
    /// missing (the run's font or a fallback face). Not from the status bar's list, which is by
    /// font name: a font also used for Latin text is listed with the faces that text is drawn
    /// in. Whatever is selected: selected Latin text shows no East Asian font, but text typed or
    /// pasted into it would be in it.
    pub fn east_asian_font_box_warning(&mut self, font_ea: &str, font: &str) -> Option<String> {
        let shown = wordcraft_engine::cmd::font::east_asian_shown_as(&self.session.doc, font_ea, font)?;
        wordcraft_engine::cmd::font::warns(font_ea, &shown).then_some(shown)
    }

    /// The font box's warning for `font`: from the status bar's list, else, when the box shows
    /// a font to come (`ahead`), the family `unshown` says its text will be drawn in.
    fn font_box_warning_or(&mut self, font: &str, ahead: bool, unshown: impl FnOnce(&wordcraft_doc::Document) -> Option<String>) -> Option<String> {
        let layout = self.session.layout();
        let key = wordcraft_engine::cmd::font::font_key(font);
        if let Some(w) = self.cached_missing_fonts(&layout).1.get(&key) {
            return Some(w.clone());
        }
        // A font to come (typing at a collapsed caret, or what the Font dialog applies) may be in
        // no shown text yet, so the list can't have it: name the family it will be drawn in. A
        // ribbon box over a selection shows the selected text's font, which the list covers.
        let shown = ahead.then(|| unshown(&self.session.doc)).flatten()?;
        wordcraft_engine::cmd::font::warns(font, &shown).then_some(shown)
    }

    /// The count in `unit` for the status bar, computing only word count when `unit` is
    /// [`StatusCount::Words`] and the full [`StatusCounts`] has not already been cached.
    pub fn cached_status_count(&mut self, unit: StatusCount) -> usize {
        let key = self.session.rev().wrapping_mul(2) | u64::from(self.session.prefs.count_notes);
        if self.status_counts.0 == key {
            return self.status_counts.1.in_unit(unit);
        }
        if unit == StatusCount::Words {
            let doc_id = self.session.document_id();
            if let Some((cached_doc, cached_key, words)) = self.chrome.status_words
                && cached_doc == doc_id
                && cached_key == key
            {
                return words;
            }
            let words = self.session.word_count();
            self.chrome.status_words = Some((doc_id, key, words));
            return words;
        }
        self.cached_status_counts().in_unit(unit)
    }

    /// The document's counts, recomputed only when the document (or the count option) changes:
    /// words as the status bar and the Word Count dialog count them, and characters with and
    /// without spaces as the dialog does (#2797).
    pub fn cached_status_counts(&mut self) -> StatusCounts {
        // The count option changes the counts without a document change.
        let key = self.session.rev().wrapping_mul(2) | u64::from(self.session.prefs.count_notes);
        if self.status_counts.0 != key {
            let text = self.session.counted_text();
            let words = self.session.word_count();
            self.chrome.status_words = Some((self.session.document_id(), key, words));
            self.status_counts =
                (key, StatusCounts { words, chars: wordcraft_doc::count_chars(&text), chars_no_spaces: wordcraft_doc::count_chars_no_spaces(&text) });
        }
        self.status_counts.1
    }

    /// Version stamp for `AppShell`'s `title_bar` slot (`None` while popups/keytips are active so they run live).
    pub(crate) fn title_bar_slot_version(&self) -> Option<u64> {
        use std::hash::{Hash as _, Hasher as _};
        if self.chrome.undo || self.chrome.undo_closing.is_some() || self.chrome.search || self.keytips_active {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.has_document().hash(&mut h);
        self.windows.shown().hash(&mut h);
        self.session.document_id().hash(&mut h);
        self.session.doc.core.title.hash(&mut h);
        self.session.dirty.hash(&mut h);
        self.session.path.hash(&mut h);
        self.session.file_name.hash(&mut h);
        self.session.md_source.is_some().hash(&mut h);
        self.autosaves().hash(&mut h);
        self.autosave_block().map(|b| std::mem::discriminant(&b)).hash(&mut h);
        self.session.undo_label().hash(&mut h);
        self.session.author.hash(&mut h);
        self.session.user_initials().hash(&mut h);
        self.session.ribbon.qat().hash(&mut h);
        std::sync::Arc::as_ptr(&self.session.registry).hash(&mut h);
        self.ui.language.hash(&mut h);
        self.ui.quick_access_toolbar.hash(&mut h);
        self.ui.show_discord.hash(&mut h);
        self.ui.backstage.hash(&mut h);
        self.chrome.title_fit.step().hash(&mut h);
        self.chrome.focus_tick.hash(&mut h);
        self.command_states.revision().hash(&mut h);
        Some(h.finish())
    }

    /// Version stamp for `AppShell`'s `screenBar` slot.
    pub(crate) fn screen_bar_slot_version(&self) -> Option<u64> {
        use std::hash::{Hash as _, Hasher as _};
        if self.chrome.search || self.keytips_active {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&Screen::of(&self.session.view)).hash(&mut h);
        self.windows.shown().hash(&mut h);
        self.ui.language.hash(&mut h);
        std::sync::Arc::as_ptr(&self.session.registry).hash(&mut h);
        self.chrome.focus_tick.hash(&mut h);
        self.command_states.revision().hash(&mut h);
        Some(h.finish())
    }

    /// Version stamp for `AppShell`'s `ribbon` / `ribbonDrop` slots (`None` when dropped down, Backstage, or Keytips are active).
    pub(crate) fn ribbon_slot_version(&self) -> Option<u64> {
        use std::hash::{Hash as _, Hasher as _};
        if self.ribbon_dropped || self.ui.backstage || self.keytips_active || !self.dialog_host.is_empty() {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.has_document().hash(&mut h);
        self.windows.shown().hash(&mut h);
        self.session.document_id().hash(&mut h);
        let home_collapsed = self.ui.tab == "Home"
            && self.session.sel.is_collapsed()
            && self.session.painter.is_none()
            && self.session.column.is_none()
            && !self.session.selects_whole_story();
        home_collapsed.hash(&mut h);
        if home_collapsed {
            self.session.sel.focus.story.hash(&mut h);
            self.session.sel.focus.path.hash(&mut h);
            self.session.can_undo().hash(&mut h);
            self.session.can_redo().hash(&mut h);
            crate::ribbon::contextual_tabs(&self.session).hash(&mut h);
            std::sync::Arc::as_ptr(&self.session.doc.styles).hash(&mut h);
            self.session.doc.styles.gallery().len().hash(&mut h);
            std::sync::Arc::as_ptr(&self.session.doc.numbering).hash(&mut h);
            for c in &self.session.doc.settings.theme_colors {
                (c.0, c.1, c.2).hash(&mut h);
            }
            let st = wordcraft_engine::cmd::format::cached_state(&self.session);
            hash_json_value(&st, &mut h);
            if let Some(p) = self.session.doc.para_at(&self.session.sel.focus) {
                p.props.align.hash(&mut h);
                p.props.bidi.hash(&mut h);
                p.props.numbering.is_some().hash(&mut h);
                if let Some(n) = &p.props.numbering {
                    (n.num, n.level).hash(&mut h);
                }
            }
        } else {
            self.session.rev().hash(&mut h);
            self.session.sel.anchor.hash(&mut h);
            self.session.sel.focus.hash(&mut h);
        }
        self.session.pending.is_some().hash(&mut h);
        if let Some(p) = &self.session.pending {
            p.style.hash(&mut h);
            p.font.hash(&mut h);
            p.size.map(f32::to_bits).hash(&mut h);
            p.bold.hash(&mut h);
            p.italic.hash(&mut h);
            p.strike.hash(&mut h);
            p.double_strike.hash(&mut h);
            p.underline.is_some().hash(&mut h);
            p.color.is_some().hash(&mut h);
            p.highlight.is_some().hash(&mut h);
        }
        self.session.copied_format.is_some().hash(&mut h);
        self.session.painter.as_ref().map(|(_, _, sticky)| *sticky).hash(&mut h);
        self.session.math.is_some().hash(&mut h);
        self.session.md_source.is_some().hash(&mut h);
        self.session.member.is_some().hash(&mut h);
        self.session.also_selected.len().hash(&mut h);
        self.session.column_mode.hash(&mut h);
        self.session.column.is_some().hash(&mut h);
        self.canvas.last_font_color.hash(&mut h);
        self.canvas.last_shading.hash(&mut h);
        self.canvas.last_highlight.hash(&mut h);
        self.session.doc.settings.track_changes.hash(&mut h);
        let v = &self.session.view;
        std::mem::discriminant(&v.mode).hash(&mut h);
        v.read_mode.hash(&mut h);
        v.focus_mode.hash(&mut h);
        v.full_screen_view.hash(&mut h);
        v.marks.hash(&mut h);
        v.field_codes.hash(&mut h);
        self.session.prefs.marks.hidden.hash(&mut h);
        v.ruler.hash(&mut h);
        v.gridlines.hash(&mut h);
        v.table_gridlines.hash(&mut h);
        v.nav_pane.hash(&mut h);
        v.styles_pane.hash(&mut h);
        v.style_inspector.hash(&mut h);
        v.comments_pane.hash(&mut h);
        v.clipboard_pane.hash(&mut h);
        v.smart_art_pane.hash(&mut h);
        v.accessibility_pane.hash(&mut h);
        v.alt_text_pane.hash(&mut h);
        v.format_shape_pane.hash(&mut h);
        v.multi_page.hash(&mut h);
        v.single_column.hash(&mut h);
        v.fit.hash(&mut h);
        v.zoom.to_bits().hash(&mut h);
        v.dark_mode.hash(&mut h);
        v.show_markup.hash(&mut h);
        v.track_changes_pane.hash(&mut h);
        v.proofing.hash(&mut h);
        v.hide_white_space.hash(&mut h);
        v.full_screen.hash(&mut h);
        v.hide_ink.hash(&mut h);
        v.design_mode.hash(&mut h);
        v.outline.show_level.hash(&mut h);
        v.outline.first_line_only.hash(&mut h);
        v.outline.hide_formatting.hash(&mut h);
        v.read_column_width.map(f32::to_bits).hash(&mut h);
        v.read_zoom.to_bits().hash(&mut h);
        v.read_line_spacing.map(f32::to_bits).hash(&mut h);
        std::mem::discriminant(&v.read_page_color).hash(&mut h);
        std::mem::discriminant(&v.draw.mode).hash(&mut h);
        for pen in [v.draw.pen, v.draw.pencil, v.draw.highlighter] {
            pen.color.hash(&mut h);
            pen.width.to_bits().hash(&mut h);
        }
        v.draw.ink_to_shape.hash(&mut h);
        v.draw.replay.hash(&mut h);
        v.draw.pens.len().hash(&mut h);
        for p in &v.draw.pens {
            p.kind.hash(&mut h);
            p.color.hash(&mut h);
            p.width.to_bits().hash(&mut h);
        }
        self.session.ribbon.tabs.len().hash(&mut h);
        for t in &self.session.ribbon.tabs {
            t.name.hash(&mut h);
            t.hidden.hash(&mut h);
            t.custom.hash(&mut h);
            t.groups.len().hash(&mut h);
            for g in &t.groups {
                g.commands.hash(&mut h);
            }
        }
        self.session.ribbon.qat().hash(&mut h);
        std::sync::Arc::as_ptr(&self.session.registry).hash(&mut h);
        std::mem::discriminant(&self.session.units()).hash(&mut h);
        self.session.prefs.region.hash(&mut h);
        self.session.merge.kind.hash(&mut h);
        self.session.merge.headers.hash(&mut h);
        self.session.merge.rows.len().hash(&mut h);
        self.session.merge.preview.hash(&mut h);
        self.session.merge.record.hash(&mut h);
        self.session.merge.highlight.hash(&mut h);
        self.session.bib_style.hash(&mut h);
        self.session.doc.sources.len().hash(&mut h);
        for s in &self.session.doc.sources {
            s.tag.hash(&mut h);
            s.author.hash(&mut h);
            s.title.hash(&mut h);
        }
        self.session.windows.available.hash(&mut h);
        self.session.windows.current.hash(&mut h);
        self.session.windows.side_by_side.hash(&mut h);
        self.session.windows.sync_scroll.hash(&mut h);
        self.session.windows.others.len().hash(&mut h);
        for o in &self.session.windows.others {
            o.id.hash(&mut h);
            o.title.hash(&mut h);
        }
        self.ui.tab.hash(&mut h);
        self.ui.nav_tab.hash(&mut h);
        std::mem::discriminant(&self.ui.theme).hash(&mut h);
        self.ui.ribbon_collapsed.hash(&mut h);
        self.ui.quick_access_toolbar.hash(&mut h);
        self.ui.language.hash(&mut h);
        self.ui.recent_colors.hash(&mut h);
        self.ui.recent_symbols.len().hash(&mut h);
        for sym in &self.ui.recent_symbols {
            sym.ch.hash(&mut h);
            sym.font.hash(&mut h);
        }
        self.ui.font_picker.recent.hash(&mut h);
        self.ui.font_picker.favorites.hash(&mut h);
        self.ui.dark_page.hash(&mut h);
        self.font_generation.hash(&mut h);
        if self.ui.tab == "Review" {
            wordcraft_engine::proof::dictionary_generation().hash(&mut h);
        }
        self.equation_symbol_set.hash(&mut h);
        self.smart_art_item.hash(&mut h);
        self.canvas.object_gesture().is_some().hash(&mut h);
        self.canvas.table_tool.hash(&mut h);
        self.canvas.link_from.is_some().hash(&mut h);
        self.command_states.revision().hash(&mut h);
        self.chrome.focus_tick.hash(&mut h);
        if self.chrome.ribbon_context_menu {
            (true, self.chrome.ribbon_context_menu_tick).hash(&mut h);
        }
        Some(h.finish())
    }

    /// Version stamp for `AppShell`'s `status` slot (`None` while a transient status message,
    /// kept comment-draft notice, or key tips are active, so those frames run live).
    pub(crate) fn status_bar_slot_version(&self) -> Option<u64> {
        use std::hash::{Hash as _, Hasher as _};
        if status_bar::status_bar_message(self).is_some() || self.keytips_active {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.has_document().hash(&mut h);
        self.windows.shown().hash(&mut h);
        self.session.document_id().hash(&mut h);
        self.session.rev().hash(&mut h);
        self.session.sel.anchor.hash(&mut h);
        self.session.sel.focus.hash(&mut h);
        self.canvas.viewed_page.hash(&mut h);
        self.session.page_hint.hash(&mut h);
        self.status_counts.0.hash(&mut h);
        std::mem::discriminant(&self.ui.status_count).hash(&mut h);
        self.ui.language.hash(&mut h);
        self.session.prefs.default_language.hash(&mut h);
        self.session.prefs.overtype.hash(&mut h);
        self.session.prefs.count_notes.hash(&mut h);
        self.session.prefs.marks.hidden.hash(&mut h);
        std::mem::discriminant(&self.session.view.mode).hash(&mut h);
        self.session.view.read_mode.hash(&mut h);
        self.session.view.read_zoom.to_bits().hash(&mut h);
        self.session.view.zoom.to_bits().hash(&mut h);
        self.session.view.dark_mode.hash(&mut h);
        self.session.view.marks.hash(&mut h);
        self.session.view.field_codes.hash(&mut h);
        self.session.view.show_markup.hash(&mut h);
        self.session.view.read_width.to_bits().hash(&mut h);
        self.session.view.read_height.to_bits().hash(&mut h);
        self.session.view.read_line_spacing.map(f32::to_bits).hash(&mut h);
        self.session.view.read_column_width.map(f32::to_bits).hash(&mut h);
        self.chrome.page_total.hash(&mut h);
        self.session.doc.settings.track_changes.hash(&mut h);
        self.session.read_aloud.open.hash(&mut h);
        self.chrome.status_fit.step().hash(&mut h);
        self.font_generation.hash(&mut h);
        wordcraft_engine::proof::dictionary_generation().hash(&mut h);
        self.chrome.focus_tick.hash(&mut h);
        self.command_states.revision().hash(&mut h);
        Some(h.finish())
    }
}

/// Hashes a cached `format::state` JSON value without allocating.
fn hash_json_value(v: &serde_json::Value, h: &mut impl std::hash::Hasher) {
    use std::hash::Hash as _;
    std::mem::discriminant(v).hash(h);
    match v {
        serde_json::Value::Null => {}
        serde_json::Value::Bool(b) => b.hash(h),
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                (0u8, u).hash(h);
            } else if let Some(i) = n.as_i64() {
                (1u8, i).hash(h);
            } else if let Some(f) = n.as_f64() {
                (2u8, f.to_bits()).hash(h);
            }
        }
        serde_json::Value::String(s) => s.hash(h),
        serde_json::Value::Array(arr) => {
            arr.len().hash(h);
            for item in arr {
                hash_json_value(item, h);
            }
        }
        serde_json::Value::Object(map) => {
            map.len().hash(h);
            for (k, val) in map {
                k.hash(h);
                hash_json_value(val, h);
            }
        }
    }
}

/// The status bar's count line (#2797): the whole document's `total`, or "selected of total" when
/// part of it is selected, worded as the Word Count dialog words the same counts.
pub(crate) fn status_count_text(unit: StatusCount, total: usize, selected: Option<usize>) -> String {
    match (unit, selected) {
        (StatusCount::Words, None) => crate::i18n::fmt(tl!("{words} words"), &[("words", &total.to_string())]),
        (StatusCount::Words, Some(n)) => {
            crate::i18n::fmt(tl!("{selected} of {words} words"), &[("selected", &n.to_string()), ("words", &total.to_string())])
        }
        (StatusCount::Characters, None) => crate::i18n::fmt(tl!("{chars} characters"), &[("chars", &total.to_string())]),
        (StatusCount::Characters, Some(n)) => {
            crate::i18n::fmt(tl!("{selected} of {chars} characters"), &[("selected", &n.to_string()), ("chars", &total.to_string())])
        }
        (StatusCount::CharactersNoSpaces, None) => crate::i18n::fmt(tl!("{chars} characters (no spaces)"), &[("chars", &total.to_string())]),
        (StatusCount::CharactersNoSpaces, Some(n)) => {
            crate::i18n::fmt(tl!("{selected} of {chars} characters (no spaces)"), &[("selected", &n.to_string()), ("chars", &total.to_string())])
        }
    }
}

#[cfg(test)]
mod tests;
