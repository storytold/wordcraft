//! The document canvas: the pages in the framework's page view (or the reading columns in Read
//! Mode), with the page tool, caret, selection marks, overlays, rulers and balloons shown over
//! them.

// PLAN: `Cargo.toml` (app-hub) needs `craft-pages`, `craft-ui-canvas`, `craft-review` and `craft-behavior`
// as dependencies for the paths below.

use std::cell::Cell;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use craft::behavior::intent::EditCommand;
use craft::behavior::kurbo::{Point, Size};
use craft::pages::layout::{Fit, LayoutOptions, PageDisplay, SCREEN_POINTS_PER_POINT};
use craft::pages::ui::reading::{ReadingMetrics, reading_size};
use craft::pages::ui::{GoTo, MarkArea, MarkKind, PageBody, PageView, PageViewState, PlacedPage, ReadingNav, ReadingState, ReadingView, TextMarks};
use craft::ui::canvas::{Autoscroll, ContextSource, MiddleButton, NavigationOptions, ToolHost, ToolHostResponse, ToolPass, WheelScheme};
use craft::ui::contract::Show as _;

use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus::{self, EditSet, FocusTarget};
use craft::ui::style::DataColor;
use egui::{Color32, Pos2, Rect, Ui, pos2, vec2};
use serde_json::json;
use wordcraft_doc::{PartKind, Pos, StoryRef};
use wordcraft_layout::display::CommentDisplay;
use wordcraft_layout::{DocLayout, Page, Placed};

use crate::WordApp;

mod empty;
pub(crate) use empty::empty_state;
mod balloons;
mod caret;
mod column_ruler;
mod comment_mark;
pub(crate) use comment_mark::{go_to_anchor, select_pane_comment};
pub(crate) mod context_menu;
#[cfg(test)]
pub(crate) use context_menu::issue_heading;
mod cursor;
mod equation_frame;
mod geometry;
mod gridlines;
mod hf_boundary;
mod input;
mod links;
mod navigation;
mod pages;
mod reading;
mod reading_metrics;
mod revision_tip;
pub(crate) mod rulers;
mod source;
mod story;

pub use balloons::{deselect_balloon, select_balloon};
use context_menu::ContextAsk;
pub(crate) use cursor::caret_color_on;
#[cfg(test)]
pub(crate) use cursor::caret_contrast;
pub use cursor::{caret_screen, pos_from_screen};
pub use geometry::{markup_width, sync_fit_zoom};
use input::UnitDrag;
pub(crate) use input::{hold_document_selection, release_document_selection};
pub(crate) use links::follow_link;
#[cfg(test)]
use links::{field_link, is_followable_link, is_generated_bookmark_link};
pub use navigation::page_to_screen;
use navigation::viewed_page;
pub(crate) use pages::{PageKeys, dark_page, page_doc, page_screen_scale, preview_sel, screen_render_options, thumbnail_render_options};
use pages::{page_render_options, shown_layout};
use reading::{reading_anchor_page, reading_page_start, web_layout_width};
use story::dims_body;
pub use story::{editing_header_footer, in_text_box};
pub(crate) use story::{part_kind, text_box_host};

/// Points on screen per document point at 100% (96 px per inch, like a word processor).
pub const PX_PER_PT: f32 = SCREEN_POINTS_PER_POINT as f32;

/// The pages the canvas showed in its last pass, for readers outside the pass (the control channel, the status bar,
/// tests).
#[derive(Clone, Debug)]
pub(crate) struct ShownPages {
    /// The canvas body on screen.
    pub rect: Rect,
    /// The pages on screen.
    pub pages: Vec<PlacedPage>,
    /// Every page of the view's layout, on screen or not, at its screen position this pass.
    pub laid: Vec<Rect>,
    /// The area the pages show in: the body inside the rulers while they show.
    pub view: Rect,
    /// The canvas widget's id; `None` until a pass has shown it.
    pub canvas: Option<egui::Id>,
}

impl Default for ShownPages {
    fn default() -> Self {
        ShownPages { rect: Rect::NOTHING, pages: Vec::new(), laid: Vec::new(), view: Rect::NOTHING, canvas: None }
    }
}

pub struct CanvasState {
    /// The page view's state: zoom, fit, offset and current page. The session's view settings are copied in at the
    /// start of each pass and the zoom the framework changed is written back after it.
    pub(crate) view: PageViewState,
    /// Read Mode's column state.
    pub(crate) reading: ReadingState,
    /// What the last pass showed.
    pub(crate) shown: ShownPages,
    /// The page's request for the keyboard has not been taken yet (a window's page starts with it set: production's
    /// `want_focus` started on). Kept until a real run takes it, because a measuring run moves no focus
    /// (`focus::request` is `false` there).
    pub(crate) focus_pending: bool,
    /// Whether the page had the keyboard when the window's last pass ended: another window's menu reads it, since egui's
    /// focus is per viewport ([`WordApp::page_has_keys`]).
    pub(crate) page_has_keys: bool,
    /// The page asks for the keyboard between this pass and the next ([`CanvasState::focus_page_after_pass`]): always
    /// (no ids), or only while focus is still on one of the ids.
    focus_after_pass: Option<Vec<egui::Id>>,
    /// Where the page view put its pages (page, place in screen points) the last time two passes running put
    /// them in the same places: the view at rest. Page pictures are made to fill these places exactly
    /// (`source::WordPages`); while the view moves they stay as they were, so a scroll or a zoom under way makes
    /// no picture again for a place it is only passing through.
    pub(crate) settled_pages: Vec<(usize, Rect)>,
    /// How many page pictures the page view kept resident after the last pass (S-L352).
    pub(crate) resident_pictures: usize,
    /// The caret's glide and blink.
    pub(crate) glide: crate::caret_glide::CaretGlide,
    /// The comment selection and drafts, shared by the Comments pane and the balloons.
    pub(crate) comments: craft::review::ui::CommentsPanelState,
    /// Document comment ID of the inline draft; the shared editor stores only its current ordinal.
    pub(crate) comment_draft_id: Option<u32>,
    /// `(document_id, comment_id)` whose edit field in the Comments pane should receive focus (#10027).
    pub(crate) pending_comment_focus: Option<(u64, u32)>,
    /// `(document_id, comment_id)` picked in the Comments pane: its range is outlined on the page while the pane shows
    /// (#10108). A click on the page drops it, as it does a selected balloon.
    pub(crate) pane_comment: Option<(u64, u32)>,
    /// The one context-menu ask waiting for the pass (`ui.contextMenu`).
    pub(crate) context_request: Option<ContextAsk>,
    /// A press on a table's selection area or move handle is held (`table_mouse`).
    pub(crate) table_dragging: bool,
    /// The table border drag in progress, a ruler's too, from the press to its release or cancel: the page paints
    /// its dashed preview from it (`table_resize`).
    pub(crate) table_resize: Option<crate::table_resize::ResizeDrag>,
    /// The ruler drag's gesture, from its first applied step to its commit or cancel.
    // PLAN: assumed `craft::behavior::GestureId` (the framework's `behavior::value::GestureId`).
    pub(crate) ruler_gesture: Option<craft::behavior::GestureId>,
    /// The content control's open popup, until it closes.
    pub(crate) control_popup: Option<crate::content_controls::ControlPopup>,
    /// The SmartArt text typing run in progress.
    // PLAN: assumed `dialogs_smart_art::TypingRun` (dialogs-w17).
    pub(crate) smart_art_run: Option<crate::dialogs_smart_art::TypingRun>,
    /// The object gesture the page tool holds.
    // PLAN: written by canvas-w10's page tool; `ObjectGesture` is canvas-w11's.
    pub(crate) object_gesture: Option<crate::objects::ObjectGesture>,
    /// A press on a part of the selected object's frame (a handle to size it, the one to turn it) is open: the
    /// frame is the framework's `TransformBox`, not the page tool's [`ObjectGesture`], so it is recorded here, each
    /// pass, from the box's output.
    pub(crate) frame_held: bool,
    /// The picture pixels of the object the frame's turn handle is turning, drawn once for the turn.
    pub(crate) turning: Option<crate::objects::Turning>,
    /// Page content fingerprints of the current layout, for the page revision.
    pub(crate) page_keys: PageKeys,
    /// Cached `(body.y, body.bottom)` pairs for `PageView::bodies`, keyed by the `DocLayout` instance.
    pub(crate) page_bodies: Option<(std::sync::Weak<DocLayout>, std::rc::Rc<Vec<(f64, f64)>>)>,
    /// The caret colour last worked out and the key of the place it was worked out for, so a blink doesn't rebuild the
    /// page's draw list every frame (`cursor::caret_color_at`).
    pub(crate) caret_bg: Option<(u64, Color32)>,
    /// Whether the document has tracked formatting changes, moves and deletions, by document
    /// revision: finding out walks every paragraph, too slow for every frame (#811).
    markup_facts: Cell<Option<((u64, u64), [bool; 3])>>,
    pub scroll_to_caret: bool,
    /// Set while a pointer-triggered command runs through `WordApp::run_keep_view`
    /// to suppress automatic scrolling to the caret.
    pub keep_view: bool,
    /// A heading navigation click aligns its page against the navigation pane, not just visible.
    pub(crate) nav_to_caret: bool,
    /// Reading controls (as opposed to window resizes) must reflow at once.
    pub(crate) read_force_reflow: bool,
    /// Web Layout's width follows the window once a drag has settled, not on every frame of it.
    web_viewport: reading::Settle,
    /// Side gutter the last `PageView` pass laid pages out with (`PageSpacing::side`), in screen points.
    pub(crate) page_side: Option<f32>,
    /// `PageView`'s side gutter changed since the last Web Layout pass, so Web Layout must reflow at once.
    web_force_reflow: bool,
    /// First text position on the column currently leading the reading view, captured from the last
    /// pass's layout. Survives changing page sizes, even when the caret stays elsewhere.
    pub(crate) read_first_visible: Option<Pos>,
    /// A text-selection drag is in progress.
    dragging: bool,
    /// Alt+drag: where the column (block) selection started (page, x, y) and its last end.
    column_drag: Option<((usize, f32, f32), (usize, f32, f32))>,
    /// The first press of the current run of presses moved header/footer editing into another
    /// header/footer; the double-click it starts doesn't select a word there.
    hf_press_switched: bool,
    /// A drag after a double-click, triple-click or Ctrl/⌘+click: the unit it extends by, the
    /// unit first selected, and the last position the pointer hit.
    unit_drag: Option<UnitDrag>,
    pub last_highlight: String,
    pub last_font_color: String,
    pub last_shading: String,
    pub open_url: Option<String>,
    /// The page being looked at (0-based), for the status bar (#3880): the caret's page while the
    /// caret is on screen, else the page at the top of the window. None until the canvas is drawn.
    pub viewed_page: Option<usize>,
    pub ime_preedit: String,
    /// The chars of `ime_preedit` the input method marks as its cursor or selection, as it reports
    /// them (unchecked).
    pub(crate) ime_preedit_range: Option<std::ops::Range<usize>>,
    pub context_issue: Option<serde_json::Value>,
    pub context_synonyms: Option<serde_json::Value>,
    /// The right-click context menu is open (the mini toolbar stands down while it is).
    pub context_menu_open: bool,
    /// Where the open context menu is anchored: the framework keeps an anchor only for a context opening, and this menu opens by the app's one ask.
    pub(crate) context_menu_at: Option<Pos2>,
    /// Whether that anchor came from a pointer right click, so the menu hangs at the framework's
    /// pointer anchor instead of a screen point mapped into the opener's layer.
    pub(crate) context_menu_pointer: bool,
    /// Screen rect of the selection's first line, for the floating mini toolbar.
    pub mini_anchor: Option<Rect>,
    /// The selection the mini toolbar was put away for by a click outside the document (the
    /// ribbon, a pane, the status bar); it comes back when the selection changes.
    pub mini_dismissed: Option<wordcraft_engine::Selection>,
    /// Crop mode (Picture Format › Crop) is on for the picture here (`crop`).
    pub(crate) crop: Option<wordcraft_doc::Pos>,
    /// An ink stroke being drawn with a pen (Draw tab).
    pub(crate) ink: Option<crate::ink::InkDrag>,
    /// The eraser is down: whether it has erased anything in this drag yet.
    pub(crate) erasing: Option<bool>,
    /// The lasso being drawn or dragged, and Ink Replay (Draw tab).
    pub(crate) ink_ui: crate::ink::InkUi,
    /// Synchronous Scrolling (#322): document points the partner window scrolled, still to apply…
    pub(crate) sync_in: f32,
    /// …and this window's own scrolling since the last frame, for the partner.
    pub(crate) sync_out: f32,
    /// Screen rects of the comment balloons last frame (for the control channel and tests).
    pub balloon_rects: Vec<(u32, Rect)>,
    /// Draw Table or Eraser is on (`table_pen`): presses draw instead of moving the caret.
    pub table_tool: Option<crate::table_pen::TableTool>,
    /// The Draw Table stroke (or eraser press) in progress, written during one gesture and cleared on release
    /// or cancel.
    pub(crate) table_stroke: Option<crate::table_pen::PenStroke>,
    /// An input method's `DeleteSurrounding` just erased text with this formatting: the text it
    /// sends next replaces it, keeps the formatting and joins the same undo step
    /// (`keys::delete_surrounding`, #1480).
    pub(crate) ime_join_text: Option<wordcraft_doc::props::CharProps>,
    /// An automatic change (AutoCorrect, AutoFormat) altered the text around the caret: the
    /// input method is asked to start afresh (#1480).
    pub(crate) ime_reset: bool,
    /// A replacement or an unsupported IME mutation means the next observation must interrupt
    /// the live composition, whatever the surrounding text looks like.
    pub(crate) ime_interrupt_now: bool,
    /// A nonempty preedit lost its body/equation target. The next canvas event batch must
    /// reject that old composition's queued replacement before dispatching any mutation.
    pub(crate) ime_interrupted_preedit: bool,
    /// The last bounded surrounding window and the `(revision, cursor, anchor)` it was built
    /// from. An idle pass reuses it instead of walking a long paragraph again.
    pub(crate) ime_window_cache: Option<(u64, wordcraft_doc::Pos, wordcraft_doc::Pos, Option<wordcraft_doc::ime_text::ImeWindow>)>,
    /// Create Link is waiting for a click on the text box to link to: the linking box's object.
    pub(crate) link_from: Option<wordcraft_doc::Pos>,
    /// The kind of tab stop a click on the ruler sets (the selector in the rulers' corner).
    pub tab_kind: wordcraft_doc::props::TabAlign,
    /// The rows and columns hovered in Insert › Table's grid this frame: the page shows that
    /// table where it would go (#3931). Set by the grid each frame, taken by [`show`].
    pub(crate) table_preview: Option<(usize, usize)>,
    /// A command (id, params) the page shows run on the selection, without running it: the
    /// formatting button the floating mini toolbar is hovered over. Set each frame, taken by [`show`].
    pub(crate) command_preview: Option<(String, serde_json::Value)>,
    /// The command preview the page last drew, so the bar repaints only when its hover changes.
    pub(crate) command_previewed: Option<(String, serde_json::Value)>,
    /// The preview a bar list (font, size, highlight, font colour) started: the framework reports a
    /// list's preview once, when it starts (`Preview::Shows`) and once when it ends, so the bar keeps
    /// it here and re-asserts it each frame until the list's `Preview::Ended`.
    pub(crate) list_preview: Option<(String, serde_json::Value)>,
    /// The scroll offset held while a command preview is shown, so the page does not move as
    /// the previewed text reflows.
    pub(crate) preview_scroll: Option<(f64, f64)>,
    /// The table grid or formatting toolbar hover evaluated for this document, selection and view.
    /// Keep a deferred preview too, so a stationary pointer only asks for one trial layout.
    layout_preview: Option<LayoutPreview>,
    /// Snapshot of `session.doc` for `(document_id, rev)`, shared via `Arc::clone` across
    /// unchanged frames instead of cloning the full `Document` every pass.
    doc_snapshot: Option<((u64, u64), Arc<wordcraft_doc::Document>)>,
    /// On the web, Mod+Shift+V pasted formatting from its key press: the browser's paste event
    /// that follows is the same keystroke and pastes nothing (#5616). Any other key press, pointer
    /// press, focus change, or wait past `PASTE_WAIT` clears it.
    pub(crate) ignore_next_paste: bool,
    /// Input time (seconds) when `ignore_next_paste` was armed.
    pub(crate) paste_wait_since: Option<f64>,
    /// Whether the platform sends a paste event after Mod+Shift+V's key (true on the web).
    pub(crate) paste_event_follows_chord: bool,
    /// The paired browser paste arrived and was dropped in the same frame as Mod+Shift+V, before
    /// `run_fired` runs in the next frame.
    pub(crate) paste_event_consumed_same_frame: bool,
    /// Mod+Shift+V was pressed in this frame, before `run_fired` runs in the next frame (#8547).
    pub(crate) mod_shift_v_pressed: bool,
    /// Index, within the current frame's `input.events`, of the secondary release that opened or
    /// moved the row context menu. Post-paint dismissal compares it with the outside primary
    /// release so an earlier click in the same batch cannot close a menu opened later (#10132
    /// review). Cleared at the start of each frame, set when a pointer ask shows the menu.
    pub(crate) context_menu_touch: Option<usize>,
    /// Screen point where the current secondary press began, with the frame time, kept across
    /// frames until its release is consumed. The open-menu fallback rejects a drag that started
    /// on a menu control, even if it ends over document text (#10132 review).
    pub(crate) secondary_press_origin: Option<(Pos2, f64)>,
    /// `secondary_press_origin` as it stood before this frame recorded a fresh press. Any
    /// secondary release in this frame belongs to that earlier press, never to a press that
    /// arrives alongside the release — a menu-row press from the previous frame dragged onto
    /// the document, then released while a new document press starts, must stay rejected
    /// (#10132 cross-frame finding 4897954041).
    pub(crate) secondary_press_release_base: Option<(Pos2, f64)>,
    /// Frame sequence at which `secondary_press_release_base` was captured; repeated layout
    /// passes in one frame must not rotate the base again. A monotonic sequence is used instead
    /// of the wall-clock time because browsers can report the same `performance.now()` for two
    /// consecutive frames, which would keep a stale press as the release base (#10132 review,
    /// finding 4901369386).
    pub(crate) secondary_press_base_seq: Option<u64>,
    /// Monotonic frame counter, advanced once per `track_secondary_press` call (one per frame).
    pub(crate) secondary_press_seq: u64,
    /// Whether a secondary press is still held (not yet released or cancelled). While pending,
    /// its age must not expire: a long hold can still reposition the menu (#10132 review,
    /// finding 4901369388).
    pub(crate) secondary_press_pending: bool,
    /// The held state a secondary release consumed in this pass. `track_secondary_press` clears
    /// `secondary_press_pending` before the fallback reads it; keeping the consumed value lets a
    /// long hold bypass the age check while a press that follows a release in the same batch does
    /// not inherit it (#10132 review 6322943177).
    pub(crate) secondary_press_release_pending: bool,
    /// Largest distance from the secondary press origin seen while the button was held. Endpoint
    /// distance alone misses an out-and-back drag (press A, move away, return to A, release):
    /// both ends coincide but the gesture was a drag, so the menu must not retarget
    /// (#10132 re-review).
    pub(crate) secondary_press_max_drag: f32,
    /// Maximum travel of the gesture whose release this frame's fallbacks will judge. Locked when
    /// a secondary release is seen, so a new press later in the same batch cannot overwrite it
    /// (#10132 re-review, release-then-press batch).
    pub(crate) secondary_release_max_drag: f32,
    /// Secondary presses in this event batch that began on another owner's popup. A popup may
    /// close while the button is held, so a fallback must reject the gesture by its *press* point,
    /// not merely because some other press in the batch hit a popup (#10132 re-review).
    pub(crate) secondary_popup_presses: Vec<Pos2>,
}

type PreviewPage = (wordcraft_doc::Document, wordcraft_engine::Selection, Arc<DocLayout>);

struct LayoutPreview {
    request: (String, serde_json::Value, u64, u64, wordcraft_engine::Selection),
    live: Arc<DocLayout>,
    shown: Option<PreviewPage>,
}

impl CanvasState {
    fn shown_preview(&self) -> Option<&PreviewPage> {
        self.layout_preview.as_ref()?.shown.as_ref()
    }

    /// Returns cached `(body.y, body.bottom)` pairs for `layout`, rebuilding only when the layout changes.
    pub(crate) fn cached_page_bodies(&mut self, layout: &Arc<DocLayout>) -> std::rc::Rc<Vec<(f64, f64)>> {
        if let Some((weak, bodies)) = &self.page_bodies
            && weak.upgrade().is_some_and(|prev| Arc::ptr_eq(&prev, layout))
        {
            return std::rc::Rc::clone(bodies);
        }
        let bodies: std::rc::Rc<Vec<(f64, f64)>> =
            std::rc::Rc::new(layout.pages.iter().map(|p| (f64::from(p.body.y), f64::from(p.body.bottom()))).collect());
        self.page_bodies = Some((Arc::downgrade(layout), std::rc::Rc::clone(&bodies)));
        bodies
    }

    /// Forget a secondary press that began on a menu row when that menu closes. Keeping it would
    /// let a release over the document, after the button stayed down through Escape or another
    /// close, pair with the old menu press and move the selection (#10132 review finding).
    pub(crate) fn clear_secondary_press(&mut self) {
        self.secondary_press_origin = None;
        self.secondary_press_release_base = None;
        self.secondary_press_base_seq = None;
        self.secondary_press_pending = false;
        self.secondary_press_release_pending = false;
        self.secondary_press_max_drag = 0.0;
        self.secondary_release_max_drag = 0.0;
        self.secondary_popup_presses.clear();
    }

    /// Another document is shown in the window: everything about the page that was shown (drags,
    /// menus, the input method's composition, a scroll in progress…) starts afresh. What belongs
    /// to the window or the user stays: the colours last applied, the ruler's tab kind and the
    /// faces added for interface text. `seen`: the document was shown before, so the view stays
    /// where it was rather than going to the caret.
    pub(crate) fn show_other_document(&mut self, seen: bool) {
        let old = std::mem::take(self);
        let ime_reset = !old.ime_preedit.is_empty() || old.ime_preedit_range.is_some();
        *self = CanvasState {
            last_highlight: old.last_highlight,
            last_font_color: old.last_font_color,
            last_shading: old.last_shading,
            tab_kind: old.tab_kind,
            // The window's page is the same widget, and keeps the keyboard it had: without its id the page would
            // count as unfocused for the pass that shows the new document, and report no editor to the input method.
            // The pages it placed were the old document's.
            shown: ShownPages { pages: Vec::new(), laid: Vec::new(), ..old.shown },
            scroll_to_caret: !seen,
            comments: old.comments,
            comment_draft_id: old.comment_draft_id,
            ime_reset,
            ..CanvasState::default()
        };
    }

    /// Stop a text-selection drag when the pointer gesture becomes an object drag.
    pub(crate) fn cancel_text_drag(&mut self) {
        self.dragging = false;
        self.column_drag = None;
        self.unit_drag = None;
    }

    /// Asks for the page's keyboard focus. A request the framework could not take (no page shown yet, or a measuring
    /// run, which moves no focus) is kept and made again by the next pass that shows the page. Whether it was taken.
    pub fn focus_page(&mut self, ctx: &egui::Context) -> bool {
        let taken = self.shown.canvas.is_some_and(|id| focus::request(ctx, FocusTarget::Id(id)));
        self.focus_pending = !taken;
        taken
    }

    /// Clears any pending request to return keyboard focus to the page.
    pub(crate) fn cancel_focus_page(&mut self) {
        self.focus_pending = false;
        self.focus_after_pass = None;
    }

    /// Asks for the page's keyboard focus once this pass is over, for a control whose press moves focus at the
    /// pass's end (a ribbon tab: the framework's press focus would override a request made in the pass).
    pub(crate) fn focus_page_after_pass(&mut self) {
        self.focus_after_pass = Some(Vec::new());
    }

    /// [`focus_page_after_pass`](Self::focus_page_after_pass) for a menu that closed this pass, opened by `opener`:
    /// only while focus is still in the menu or back on its opener then. The press that closed it may have given a
    /// field the focus, which keeps it.
    pub(crate) fn focus_page_after_menu(&mut self, ctx: &egui::Context, opener: egui::Id) {
        if self.focus_after_pass.is_none() {
            let held = ctx.memory(|m| m.focused());
            self.focus_after_pass = Some(std::iter::once(opener).chain(held).collect());
        }
    }

    /// Makes the request [`focus_page_after_pass`](Self::focus_page_after_pass) kept, between passes: the framework
    /// takes it at the next pass's begin.
    pub(crate) fn take_focus_after_pass(&mut self, ctx: &egui::Context) {
        let Some(ids) = self.focus_after_pass.take() else { return };
        let focused = ctx.memory(|m| m.focused());
        if ids.is_empty() || ids.iter().any(|id| focused == Some(*id) || focus::has(ctx, *id)) {
            self.focus_page(ctx);
        }
    }

    /// The canvas body on screen, once a pass has shown it.
    pub fn canvas_rect(&self) -> Option<Rect> {
        self.shown.canvas.map(|_| self.shown.rect)
    }

    /// The zoom the page view shows (1.0 = 100%).
    pub fn zoom(&self) -> f64 {
        self.view.zoom
    }

    /// The pages on screen in the last pass: page index and screen rectangle.
    pub fn page_rects(&self) -> impl Iterator<Item = (usize, Rect)> + '_ {
        self.shown.pages.iter().map(|p| (p.page, p.rect))
    }

    /// The area the pages show in, once a pass has shown them: the canvas body inside the rulers while they show.
    pub fn view_rect(&self) -> Option<Rect> {
        self.shown.canvas.map(|_| self.shown.view)
    }

    /// Every page's rectangle on screen in the last pass, in page order, including pages scrolled out of view.
    pub fn laid_page_rects(&self) -> &[Rect] {
        &self.shown.laid
    }

    /// The canvas widget's id, once a pass has shown it.
    pub fn canvas_id(&self) -> Option<egui::Id> {
        self.shown.canvas
    }

    /// Whether `p` is on the canvas body.
    pub fn contains(&self, p: Pos2) -> bool {
        self.shown.canvas.is_some() && self.shown.rect.contains(p)
    }

    /// Whether the canvas has the keyboard.
    pub fn focused(&self, ctx: &egui::Context) -> bool {
        self.shown.canvas.is_some_and(|id| focus::has(ctx, id))
    }

    /// The object gesture the page tool holds, if one runs.
    pub(crate) fn object_gesture(&self) -> Option<&crate::objects::ObjectGesture> {
        self.object_gesture.as_ref()
    }

    /// Whether a press on a part of the selected object's frame (size or turn handle) is open.
    pub fn frame_gesture(&self) -> bool {
        self.frame_held
    }

    /// The comment whose balloon is selected, as the document's comment id.
    pub fn selected_balloon(&self) -> Option<u32> {
        self.comments.selected.lead.and_then(|id| u32::try_from(id.0).ok())
    }
}

impl Default for CanvasState {
    /// Creates empty canvas state: page keys, scroll flags, and inactive drag and column-selection
    /// state.
    fn default() -> Self {
        CanvasState {
            view: PageViewState::default(),
            reading: ReadingState::default(),
            shown: ShownPages::default(),
            focus_pending: true,
            page_has_keys: false,
            focus_after_pass: None,
            settled_pages: Vec::new(),
            resident_pictures: 0,
            glide: crate::caret_glide::CaretGlide::default(),
            comments: Default::default(),
            comment_draft_id: None,
            pending_comment_focus: None,
            pane_comment: None,
            context_request: None,
            ruler_gesture: None,
            control_popup: None,
            table_dragging: false,
            table_resize: None,
            smart_art_run: None,
            object_gesture: None,
            frame_held: false,
            turning: None,
            page_keys: PageKeys::default(),
            page_bodies: None,
            caret_bg: None,
            markup_facts: Cell::new(None),
            scroll_to_caret: true,
            keep_view: false,
            nav_to_caret: false,
            read_force_reflow: false,
            web_viewport: Default::default(),
            page_side: None,
            web_force_reflow: false,
            read_first_visible: None,
            dragging: false,
            column_drag: None,
            hf_press_switched: false,
            unit_drag: None,
            last_highlight: "yellow".into(),
            last_font_color: "C00000".into(),
            last_shading: "FFF2CC".into(),
            open_url: None,
            viewed_page: None,
            ime_preedit: String::new(),
            ime_preedit_range: None,
            context_issue: None,
            context_synonyms: None,
            context_menu_open: false,
            context_menu_at: None,
            context_menu_pointer: false,
            mini_anchor: None,
            mini_dismissed: None,
            crop: None,
            ink: None,
            erasing: None,
            ink_ui: Default::default(),
            sync_in: 0.0,
            sync_out: 0.0,
            balloon_rects: Vec::new(),
            table_tool: None,
            table_stroke: None,
            ime_join_text: None,
            ime_reset: false,
            ime_interrupt_now: false,
            ime_interrupted_preedit: false,
            ime_window_cache: None,
            link_from: None,
            tab_kind: Default::default(),
            table_preview: None,
            command_preview: None,
            command_previewed: None,
            list_preview: None,
            preview_scroll: None,
            layout_preview: None,
            doc_snapshot: None,
            ignore_next_paste: false,
            paste_wait_since: None,
            paste_event_follows_chord: cfg!(target_arch = "wasm32"),
            paste_event_consumed_same_frame: false,
            mod_shift_v_pressed: false,
            context_menu_touch: None,
            secondary_press_origin: None,
            secondary_press_release_base: None,
            secondary_press_base_seq: None,
            secondary_press_seq: 0,
            secondary_press_pending: false,
            secondary_press_release_pending: false,
            secondary_press_max_drag: 0.0,
            secondary_release_max_drag: 0.0,
            secondary_popup_presses: Vec::new(),
        }
    }
}

/// Settles the reading size and Web Layout's width from the room, and returns the text anchor to restore after a
/// Read Mode reflow.
fn update_viewport(app: &mut WordApp, full: Rect, metrics: &ReadingMetrics, side: f32, ctx: &egui::Context) -> Option<Pos> {
    let mut reflow_anchor: Option<Pos> = None;
    if app.session.view.read_mode {
        let scale = ReadingView::screen_scale(app.session.view.read_zoom.clamp(0.75, 1.5));
        let (w, h) = reading_size(full.size(), scale, metrics, app.session.view.read_column_width);
        let changed = (app.session.view.read_width - w).abs() > 0.5 || (app.session.view.read_height - h).abs() > 0.5;
        let forced = std::mem::take(&mut app.canvas.read_force_reflow);
        if changed || forced {
            reflow_anchor = app.canvas.read_first_visible.clone();
            app.session.view.read_width = w;
            app.session.view.read_height = h;
            // Without an anchor (Read Mode was just entered) the view starts at the caret.
            app.canvas.scroll_to_caret |= reflow_anchor.is_none();
        }
        app.canvas.web_force_reflow = false;
    } else {
        if app.session.view.mode == wordcraft_layout::ViewMode::Web {
            // Web Layout wraps to the work area (#1876).
            let scale = app.session.view.zoom.clamp(0.1, 5.0) * PX_PER_PT;
            // The page view keeps its side gutter (`PageSpacing::side`) clear on both sides of a page, so the page
            // fits the window only when its width leaves that room.
            let w = web_layout_width((full.width() - 2.0 * side).max(0.0), scale);
            let changed = (app.session.view.web_width - w).abs() > 0.5;
            let forced = std::mem::take(&mut app.canvas.web_force_reflow);
            // At once on entry, a zoom, or a page-spacing change (the viewport holds still), after a window drag
            // has settled.
            if app.canvas.web_viewport.apply(full.size(), ctx.input(|i| i.time), changed, forced) {
                app.session.view.web_width = w;
                // The pixel offset no longer points at the same text: keep the caret's line in view.
                app.canvas.scroll_to_caret = true;
            } else if changed {
                ctx.request_repaint_after(std::time::Duration::from_millis(170));
            }
        } else {
            app.canvas.web_viewport.leave();
            app.canvas.web_force_reflow = false;
        }
        app.canvas.read_force_reflow = false;
        app.canvas.read_first_visible = None;
    }
    reflow_anchor
}

/// The layout the pass shows, after the viewport sizes are settled.
fn prepare_layout(app: &mut WordApp, full: Rect, metrics: &ReadingMetrics, side: f32, ctx: &egui::Context) -> Arc<DocLayout> {
    let reflow_anchor = update_viewport(app, full, metrics, side, ctx);
    let layout = shown_layout(app);
    if let Some(anchor) = reflow_anchor
        && let Some(page) = reading_anchor_page(&layout, &anchor)
    {
        app.canvas.reading.column = page;
    }
    layout
}

/// A click on the page leaves the selected comment balloon, and the comment picked in the Comments pane.
fn dismiss_balloon_on_canvas_click(app: &mut WordApp, out: &craft::pages::ui::PageViewOutput) {
    if out.canvas.click_at().is_none() {
        return;
    }
    app.canvas.pane_comment = None;
    if app.canvas.selected_balloon().is_some() {
        deselect_balloon(app);
    }
}

/// While the page shows a command preview the view stays where it was when the preview began:
/// no scrolling to the caret, and the offset is held against the previewed text's reflow.
fn hold_scroll_for_preview(app: &mut WordApp, offset: &mut (f64, f64)) -> bool {
    if app.canvas.command_previewed.is_none() {
        app.canvas.preview_scroll = None;
        return false;
    }
    *offset = *app.canvas.preview_scroll.get_or_insert(*offset);
    true
}

/// A single empty table cell has identical selection endpoints, so the text-highlight path draws
/// nothing. Paint the cell's own bounds from its disjoint segment instead (#10127 review).
fn collapsed_table_cell_rects(
    layout: &DocLayout,
    doc: &wordcraft_doc::Document,
    segments: &[(Pos, Pos)],
    table_paragraphs: bool,
    page_hint: usize,
) -> Vec<(usize, wordcraft_geom::Rect)> {
    let mut out = Vec::new();
    // A collapsed caret inside a cell (plain column selection) has a segment here too, but no
    // cell contents are selected: only `tools.selectAllTables` should paint full-cell geometry.
    if !table_paragraphs {
        return out;
    }
    // Index every placed cell once, keyed by its logical location, so each collapsed segment is
    // a single lookup instead of rescanning every placed item on every paint. `tools.selectAllTables`
    // can produce thousands of empty segments over a layout with thousands of items; the old
    // nested scan was quadratic in the number of cells (#10127 review, finding 4897960761).
    // Header/footer cells are placed in their own vectors, outside `page.items`.
    type CellKey = (wordcraft_doc::StoryRef, wordcraft_doc::Path, usize, usize);
    let mut by_cell: std::collections::HashMap<CellKey, Vec<(usize, wordcraft_geom::Rect)>> = std::collections::HashMap::new();
    for (pi, page) in layout.pages.iter().enumerate() {
        let mut index = |placed: &[Placed]| {
            for item in placed {
                if let Placed::Cell { rect, table, row, cell, story, covered: false, .. } = item {
                    by_cell.entry((*story, table.clone(), *row, *cell)).or_default().push((pi, *rect));
                }
            }
        };
        index(&page.items);
        index(&page.header);
        index(&page.footer);
    }
    for (a, b) in segments {
        if a != b {
            continue;
        }
        let Some((table, row, cell)) = a.path.cell() else { continue };
        let Some(t) = doc.table(a.story, &table) else { continue };
        if t.rows.get(row).and_then(|r| r.cells.get(cell)).is_none() {
            continue;
        }
        if let Some(rects) = by_cell.get(&(a.story, table, row, cell)) {
            // A repeated header/footer is painted on every page, but the text path (part_pieces)
            // selects only the hinted page: a complete repeated header paragraph is finished on
            // that page. Use the same preferred-page policy for an empty cell so a two-page header
            // table with one empty and one text cell does not show only the empty cell selected on
            // the second page. Body cells spanning pages keep every placement (#10127 review).
            let repeated = match a.story {
                wordcraft_doc::StoryRef::Part(id) => doc.parts.get(&id)
                    .is_some_and(|part| matches!(part.kind, wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer)),
                wordcraft_doc::StoryRef::Body => false,
            };
            if repeated && rects.iter().any(|(pi, _)| *pi == page_hint) {
                out.extend(rects.iter().copied().filter(|(pi, _)| *pi == page_hint));
            } else {
                out.extend(rects.iter().copied());
            }
        }
    }
    out
}

/// Column-segment rectangles: text highlights plus whole-cell geometry for any empty (collapsed)
/// segment. `selectAllTables` gives two empty cells different live endpoints, so the overall
/// selection is noncollapsed even though each segment is empty (#10127 full-review finding
/// 4897523221). Keep the `table_paragraphs` guard so ordinary column carets stay unpainted.
fn column_segment_rects(
    layout: &DocLayout,
    doc: &wordcraft_doc::Document,
    segments: &[(wordcraft_doc::Pos, wordcraft_doc::Pos)],
    table_paragraphs: bool,
    page_hint: usize,
) -> Vec<(usize, wordcraft_geom::Rect)> {
    // `selectAllTables` yields one collapsed segment per cell paragraph. Calling
    // `selection_rects` on a collapsed segment routes `paths_between` -> `walk_between`, which
    // enumerates every cell in the table just to locate one path: a 1000x63 empty table makes
    // billions of iterations before any rectangle is drawn (#10127 full-review finding
    // 4899000731). A collapsed segment renders no text highlight at all; its whole-cell
    // geometry comes from the indexed `collapsed_table_cell_rects` pass below. Skip it here.
    let mut out: Vec<(usize, wordcraft_geom::Rect)> = segments.iter()
        .filter(|(a, b)| a != b)
        .flat_map(|(a, b)| layout.selection_rects(doc, a, b, page_hint))
        .collect();
    out.extend(collapsed_table_cell_rects(layout, doc, segments, table_paragraphs, page_hint));
    out
}

/// The selection's rects by page, in page points, from the layout `layout` is of (the preview's while one shows).
fn selection_page_rects(app: &mut WordApp, layout: &DocLayout) -> Vec<(usize, wordcraft_geom::Rect)> {
    if let Some(sel) = preview_sel(app) {
        let (a, b) = sel.ordered();
        if a == b { Vec::new() } else { wordcraft_engine::cmd::table_mouse::selection_rects(layout, page_doc(app), &a, &b, app.session.page_hint) }
    } else if crate::objects::selected(app).is_some() {
        Vec::new()
    } else if let Some(range) = app.session.cell_range() {
        wordcraft_engine::cmd::table_mouse::cell_rects(layout, &app.session.doc, range)
    } else if !app.session.sel.is_collapsed() {
        match app.session.column_segments() {
            Some(segs) => {
                let table_paragraphs = app.session.column.as_ref().is_some_and(|c| c.table_paragraphs);
                column_segment_rects(layout, &app.session.doc, segs, table_paragraphs, app.session.page_hint)
            }
            None => {
                let (a, b) = app.session.sel.ordered();
                wordcraft_engine::cmd::table_mouse::selection_rects(layout, &app.session.doc, &a, &b, app.session.page_hint)
            }
        }
    } else if let Some(segs) = app.session.column_segments() {
        let table_paragraphs = app.session.column.as_ref().is_some_and(|c| c.table_paragraphs);
        collapsed_table_cell_rects(layout, &app.session.doc, segs, table_paragraphs, app.session.page_hint)
    } else {
        Vec::new()
    }
}

/// The live selection's rects on screen, from the document's own layout rather than a command
/// preview's, which can move the lines (Align Right) from under the mini toolbar's pointer.
fn live_selection_screen_rects(app: &mut WordApp, pages: &[PlacedPage]) -> Vec<Rect> {
    let layout = app.session.layout();
    let selected: Vec<_> = if crate::objects::selected(app).is_some() {
        Vec::new()
    } else if let Some(range) = app.session.cell_range() {
        wordcraft_engine::cmd::table_mouse::cell_rects(&layout, &app.session.doc, range)
    } else if !app.session.sel.is_collapsed() {
        match app.session.column_segments() {
            Some(segs) => {
                let table_paragraphs = app.session.column.as_ref().is_some_and(|c| c.table_paragraphs);
                column_segment_rects(&layout, &app.session.doc, segs, table_paragraphs, app.session.page_hint)
            }
            None => {
                let (a, b) = app.session.sel.ordered();
                wordcraft_engine::cmd::table_mouse::selection_rects(&layout, &app.session.doc, &a, &b, app.session.page_hint)
            }
        }
    } else if let Some(segs) = app.session.column_segments() {
        let table_paragraphs = app.session.column.as_ref().is_some_and(|c| c.table_paragraphs);
        collapsed_table_cell_rects(&layout, &app.session.doc, segs, table_paragraphs, app.session.page_hint)
    } else {
        Vec::new()
    };
    screen_rects(&selected, pages)
}

/// Page-point rects on the pages that are on screen, as screen rects.
fn screen_rects(rects: &[(usize, wordcraft_geom::Rect)], pages: &[PlacedPage]) -> Vec<Rect> {
    rects
        .iter()
        .filter_map(|(page, r)| {
            let placed = pages.iter().find(|p| p.page == *page)?;
            let a = placed.to_screen(Point::new(f64::from(r.x), f64::from(r.y)));
            let b = placed.to_screen(Point::new(f64::from(r.x + r.w), f64::from(r.y + r.h)));
            Some(Rect::from_two_pos(a, b))
        })
        .collect()
}

/// A page-point rect as a mark area.
fn mark_area(page: usize, r: &wordcraft_geom::Rect, kind: MarkKind) -> MarkArea {
    let rect = craft::behavior::kurbo::Rect::new(f64::from(r.x), f64::from(r.y), f64::from(r.x + r.w), f64::from(r.y + r.h));
    MarkArea::new(page, rect, kind)
}

/// The selection, Find › Reading Highlight and Read Aloud marks, in page points.
pub(crate) fn mark_areas(app: &mut WordApp, layout: &DocLayout, selected: &[(usize, wordcraft_geom::Rect)]) -> Vec<MarkArea> {
    let mut areas: Vec<MarkArea> = selected.iter().map(|(page, r)| mark_area(*page, r, MarkKind::Selection)).collect();
    // Find's places are the document's, not the preview's.
    if preview_sel(app).is_none() {
        let hint = app.session.page_hint;
        // Highlight Navigation pane search results across all tabs while the pane is open (#9229, #9408).
        let found: Vec<(Pos, Pos)> = if app.session.find.highlight {
            app.session.find_highlights().iter().take(5000).cloned().collect()
        } else if app.session.view.nav_pane && crate::panes::results_match(app) {
            app.session.find_results().iter().take(5000).cloned().collect()
        } else {
            Vec::new()
        };
        for (a, b) in &found {
            for (page, r) in layout.selection_rects(&app.session.doc, a, b, hint) {
                areas.push(mark_area(page, &r, MarkKind::Found));
            }
        }
    }
    if let Some((a, b)) = crate::read_aloud::highlight(app) {
        for (page, r) in layout.selection_rects(&app.session.doc, &a, &b, app.session.page_hint) {
            areas.push(mark_area(page, &r, MarkKind::Spoken));
        }
    }
    areas
}

/// The navigation options of WordCraft's canvas: the document wheel scheme, the document wheel notch
/// ([`crate::scroll::NOTCH_PX`]), eased wheel scrolling when animations are enabled, and middle-click autoscroll
/// where the platform has the gesture (not macOS, iOS or the web, whose middle button has its own meaning).
fn navigation_options(animations: bool) -> NavigationOptions {
    let mut options = NavigationOptions::default();
    options.middle_button =
        if cfg!(any(target_os = "macos", target_os = "ios", target_arch = "wasm32")) { MiddleButton::Pan } else { MiddleButton::AutoScroll };
    options.wheel = WheelScheme::Document;
    // Browsers report three lines per notch where native platforms report one.
    options.wheel_line = if cfg!(target_arch = "wasm32") { crate::scroll::NOTCH_PX / 3.0 } else { crate::scroll::NOTCH_PX };
    options.eased_wheel = animations;
    // macOS, Windows and the web supply momentum. Wayland supplies point deltas and a gesture
    // end, so the canvas can glide after lift (#8855).
    // On X11 winit reports both touchpads and wheels as line deltas with phase Moved. Enabling
    // glide there has no effect until the backend can distinguish the gestures (#9115).
    options.touchpad_glide = !cfg!(any(target_os = "macos", target_os = "ios", target_os = "windows", target_arch = "wasm32"));
    options
}

/// The session's view settings as the page view's state for this pass.
fn sync_view_state(app: &WordApp, state: &mut PageViewState) {
    let v = &app.session.view;
    let web = v.mode != wordcraft_layout::ViewMode::Print;
    let editing_part = matches!(app.session.sel.focus.story, StoryRef::Part(_));
    state.continuous = true;
    state.cover = false;
    state.page_gaps = !web;
    state.fit = if web {
        Fit::None
    } else {
        match v.fit.as_str() {
            "pageWidth" => Fit::Width,
            "onePage" | "multiplePages" => Fit::Page,
            _ => Fit::None,
        }
    };
    // A wheel or pinch zoom is the view's own, anchored at the pointer, and reaches the session rounded to a whole
    // percent (`show_pages`): the view keeps its exact zoom while it rounds to the session's, or the rounding would
    // move the place under the pointer on the next pass.
    let session_zoom = f64::from(if v.zoom.is_finite() { v.zoom.clamp(0.1, 5.0) } else { 1.0 });
    if (state.zoom * 100.0).round() != (session_zoom * 100.0).round() {
        state.zoom = session_zoom;
    }
    state.display = if web || v.fit == "onePage" || v.fit == "pageWidth" || v.single_column { PageDisplay::Single } else { PageDisplay::Columns };
    state.hide_white_space = v.hide_white_space && v.mode == wordcraft_layout::ViewMode::Print && !editing_part;
}

/// Every page of the pass's layout on screen: the layout's content rects moved by where a placed page shows.
fn laid_rects(out: &craft::pages::ui::PageViewOutput) -> Vec<Rect> {
    let Some(shift) = out.pages.iter().find_map(|placed| {
        let r = out.layout.rects.get(placed.page)?;
        Some(placed.rect.min - pos2(r.x0 as f32, r.y0 as f32))
    }) else {
        return Vec::new();
    };
    let at = |x: f64, y: f64| pos2(x as f32, y as f32) + shift;
    out.layout.rects.iter().map(|r| Rect::from_min_max(at(r.x0, r.y0), at(r.x1, r.y1))).collect()
}

/// What the page body decided about the scroll position, applied after the pass.
#[derive(Clone, Copy, Debug, Default)]
struct ScrollFix {
    /// Move the offset by this much (screen points).
    delta: (f64, f64),
    /// Bring this page, with this fraction of its height, to the top.
    go_to: Option<(usize, f64)>,
}

/// How far a caret rect `target` lies outside `view` on one axis: negative above/left, positive below/right.
fn overshoot(target: (f32, f32), view: (f32, f32)) -> f64 {
    if target.0 < view.0 {
        f64::from(target.0 - view.0)
    } else if target.1 > view.1 {
        f64::from(target.1 - view.1)
    } else {
        0.0
    }
}

/// Runs the one page tool of this pass: the ink or table pen while one is on, else the text tool.
fn run_page_tool(app: &mut WordApp, ui: &Ui, layout: &Arc<DocLayout>, body: &PageBody<'_>, pass: &ToolPass) -> ToolHostResponse {
    // Page keys reach the page in every tool mode, once per pass, before the host runs.
    // PLAN: assumed `keys::page_input(app: &mut WordApp, input: &[EditorInput], pass: &ToolPass, ctx: &egui::Context)` (canvas-w10).
    crate::keys::page_input(app, &pass.editor_input, pass, ui.ctx());
    let host = ToolHost::new().enabled(!app.modal_open());
    if let Some(mut tool) = crate::ink::active_tool(app, body) {
        return host.run(ui, pass, &mut tool);
    }
    if let Some(mut tool) = crate::table_pen::active_tool(app, body) {
        return host.run(ui, pass, &mut tool);
    }
    let mut tool = input::PageTextTool::new(app, layout.clone(), body, Env::of(ui).view().shell());
    host.run(ui, pass, &mut tool)
}

/// The paper under each page, as the page raster draws it without a page color.
fn paper_color(app: &WordApp) -> Color32 {
    let p = page_render_options(app, false).blank_paper();
    Color32::from_rgb(p.0, p.1, p.2)
}

/// Remember where a secondary press began, across passes: a press on a menu row dragged onto the
/// document and released there spans frames, so the press is no longer in `i.events` when the
/// fallback sees the release (#10132 review). Store it with its time so a later release can tell
/// a fresh press from a stale one.
///
/// The press captured on entry is preserved as `secondary_press_release_base`: a release in this
/// same batch belongs to that earlier press, while the fresh press found here is the origin for a
/// *later* release. Without the split, a new document press arriving in the same frame as the
/// menu-row release overwrites the origin before the fallback reads it, and the menu moves
/// (#10132 cross-frame finding 4897954041).
pub(crate) fn track_secondary_press(app: &mut WordApp, ctx: &egui::Context) {
    let was_held = app.canvas.secondary_press_pending;
    let origin_state_before = app.canvas.secondary_press_origin;
    let origin_before = origin_state_before.map(|(p, _)| p);
    // Read popup coverage before the input closure: overlay queries touch ctx state of their
    // own, and re-entering `ctx.input` from inside it deadlocks the egui lock (#10132 re-review).
    let secondary_presses: Vec<egui::Pos2> = ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|event| match event {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: true, .. } => Some(*pos),
                _ => None,
            })
            .collect()
    });
    let popup_presses: Vec<egui::Pos2> = secondary_presses.into_iter().filter(|pos| app.popup_over_document_contains(ctx, *pos)).collect();
    app.canvas.secondary_popup_presses = popup_presses.clone();
    let (press, release, _time, held, consumed, max_drag, release_drag, eligible_pending, cancelled, release_completed) = ctx.input(|i| {
        let time = i.time;
        let mut press = None;
        let mut release = false;
        let mut held = was_held;
        let mut consumed = false;
        // A release already completed in this batch is a separate gesture from a later press that
        // focus loss may cancel (#10132 local review).
        let mut release_completed = false;
        // Only a press that has survived to this frame may authorize a stored-base release. A
        // focus loss before the release invalidates the press held from the previous frame even
        // though `was_held` was true on entry (#10132 local review).
        let mut eligible_pending = was_held;
        // egui-winit sends WindowFocused(false) on focus loss but no synthetic button release.
        // Without this, a press made before switching windows survives and a later release pairs
        // with it to move the menu. Cancel the held press and its travel on focus loss
        // (#10132 re-review).
        let mut cancelled = false;
        // The origin for this frame's movement is a fresh press if there is one, else the press
        // held from an earlier frame. Track the farthest the pointer got from it while held, so
        // an out-and-back drag (ends where it began) is still a drag (#10132 re-review).
        let mut origin = origin_before;
        // Carry the running maximum across frames: a long hold can leave the origin and return
        // over several frames, and resetting here would lose that travel. A fresh press resets it.
        let mut max_drag = app.canvas.secondary_press_max_drag;
        // The release's travel is locked when the release is seen; a new press later in the same
        // batch resets only `max_drag`, never this value (#10132 re-review).
        let mut release_drag = 0.0;
        for event in &i.events {
            match event {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, .. } => {
                    if *pressed {
                        // A press that begins on another owner's popup belongs to that popup for
                        // the whole gesture: closing the popup with Escape while the button is
                        // held must not let the later release open the document menu underneath
                        // (#10132 re-review).
                        if popup_presses.contains(pos) {
                            press = None;
                            origin = None;
                            held = false;
                            eligible_pending = false;
                            max_drag = 0.0;
                            cancelled = true;
                        } else {
                            press = Some((*pos, time));
                            origin = Some(*pos);
                            held = true;
                            max_drag = 0.0;
                        }
                    } else {
                        release = true;
                        if held {
                            release_drag = max_drag;
                            release_completed = true;
                            consumed = true;
                            held = false;
                        }
                    }
                }
                egui::Event::PointerMoved(pos) if held => {
                    if let Some(o) = origin {
                        max_drag = max_drag.max(o.distance(*pos));
                    }
                }
                egui::Event::WindowFocused(false) if held => {
                    // Cancel at the event's position, not after the loop: a fresh press later in
                    // the same batch (after focus returns) must survive (#10132 local review).
                    // A completed release earlier in the batch has no held press to cancel; its
                    // locked travel must survive a later focus change.
                    cancelled = true;
                    origin = None;
                    held = false;
                    max_drag = 0.0;
                    press = None;
                    eligible_pending = false;
                    // A release earlier in this batch has already locked its own travel and
                    // eligibility. Cancelling this held press must not rewrite that gesture.
                    if !release_completed {
                        release = false;
                        release_drag = 0.0;
                        consumed = false;
                    }
                }
                _ => {}
            }
        }
        (press, release, time, held, consumed, max_drag, release_drag, eligible_pending, cancelled, release_completed)
    });
    app.canvas.secondary_press_max_drag = max_drag;
    if release {
        app.canvas.secondary_release_max_drag = release_drag;
    }
    // Advance the frame sequence and capture the frame's starting origin once. A release in
    // this frame is paired against that value; a press found now becomes the origin for a
    // *later* release. Use a monotonic sequence instead of `time`: browsers can report the same
    // `performance.now()` for two frames, and a wall-clock compare would keep a stale base
    // (#10132 finding 4901369386). The sequence advances once per call (one call per frame), so
    // repeated layout passes in one pass never rotate the base twice.
    app.canvas.secondary_press_seq = app.canvas.secondary_press_seq.wrapping_add(1);
    let seq = app.canvas.secondary_press_seq;
    if cancelled {
        // Focus loss invalidates the currently held press, at the cancellation point rather than
        // after the batch: a later press in the same batch is a new gesture and must survive
        // (#10132 local review).
        app.canvas.secondary_press_origin = None;
    }
    if release_completed {
        // The release belongs to the press that was held on entry, even if a later press in the
        // batch was cancelled by focus loss. Keep that pairing base for this frame's fallback.
        if app.canvas.secondary_press_base_seq != Some(seq) {
            app.canvas.secondary_press_release_base = origin_state_before;
            app.canvas.secondary_press_base_seq = Some(seq);
        }
    } else if cancelled {
        app.canvas.secondary_press_release_base = None;
    } else if app.canvas.secondary_press_base_seq != Some(seq) {
        app.canvas.secondary_press_release_base = app.canvas.secondary_press_origin;
        app.canvas.secondary_press_base_seq = Some(seq);
    }
    // Track whether the button is still held so a long hold does not expire its press. A release
    // consumes the pending press; a focus loss invalidates it even when `was_held` was true on
    // entry (#10132 local review). Keep the consumed value separate from the state after the frame:
    // a release followed by a fresh press in the same batch must not let the old release clear the
    // new press's pending flag, nor should the new press make a three-second hold look stale
    // (#10132 review 6322943177).
    app.canvas.secondary_press_release_pending = eligible_pending || consumed;
    app.canvas.secondary_press_pending = held;
    if let Some(press) = press {
        app.canvas.secondary_press_origin = Some(press);
    }
}

/// The secondary release of this pass in screen coordinates, paired with where its press began.
/// The page tool normally reports a secondary click as a context request, but an already-open
/// context menu can absorb the press and leave the tool without a request. The app still sees the
/// release, which is enough to move the open menu. A release alone is not proof of a click: a
/// press on a menu row dragged onto the document also produces one, so the caller checks the press
/// origin against the menu controls before acting (#10132 review). A press in an earlier pass is
/// used only while it is still held: an age check alone would reuse a released press for an unrelated
/// web pointer-up and move the menu and selection (#10132 review finding 4907628712).

fn secondary_release_at(ctx: &egui::Context, stored_press: Option<(Pos2, f64)>, press_pending: bool) -> Option<(Pos2, Pos2)> {
    ctx.input(|i| {
        // Pair the release with a press that came BEFORE it in this event batch. Searching for
        // the last press independently can pair a release with a press that follows it in the
        // same frame (a menu-row release over the document, then a new document press), which
        // would let the fallback move the menu and selection (#10132 follow-up, finding
        // 4897923491). Only when no earlier press is in the batch do we use the stored one.
        let (release_idx, release) = i.events.iter().enumerate().rev().find_map(|(idx, event)| match event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: false, .. } => Some((idx, *pos)),
            _ => None,
        })?;
        // A focus loss breaks the gesture: a later release must not pair with a press from
        // before it, whether that press was in this batch or held from an earlier frame
        // (#10132 local review). A press after focus returns is still eligible.
        let after_focus_loss = i.events[..release_idx].iter().rposition(|e| matches!(e, egui::Event::WindowFocused(false))).map_or(0, |idx| idx + 1);
        let press = i.events[after_focus_loss..release_idx]
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: true, .. } => Some(*pos),
                _ => None,
            })
            .or_else(|| {
                // Only an unconsumed press may authorize the release, and only when no focus
                // loss came after it. `press_pending` is true for a press held across frames;
                // an already-consumed press stays in the stored base for ordering checks but
                // must never be paired again (#10132 finding 4907628712).
                (after_focus_loss == 0).then_some(stored_press).flatten().and_then(|(p, _)| press_pending.then_some(p))
            })?;
        Some((release, press))
    })
}

/// A secondary gesture that moved this far is a drag, not a click: it must not retarget the open
/// menu or its selection. Both canvas fallbacks and the navigation fallback use this one check so
/// an out-and-back drag cannot slip through on matching endpoints (#10132 re-review).
/// Index of the batch's matched secondary release, for the menu's opening touch. Kept as a
/// separate lookup so `secondary_release_at` keeps its two-point return used by the pairing tests:
/// dismissal must compare against this release, not a later outside primary release in the batch
/// (#10132 re-review).
fn secondary_release_idx(ctx: &egui::Context) -> Option<usize> {
    ctx.input(|i| {
        i.events.iter().enumerate().rev().find_map(|(idx, event)| match event {
            egui::Event::PointerButton { button: egui::PointerButton::Secondary, pressed: false, .. } => Some(idx),
            _ => None,
        })
    })
}

const SECONDARY_CLICK_MAX_DRAG: f32 = 6.0;

/// Whether a secondary gesture from `press` to `at` was a drag. Uses the largest movement while
/// held, not just the endpoints, so a press–move-away–return–release is still rejected.
pub(crate) fn secondary_drag_exceeded(app: &WordApp, at: Pos2, press: Pos2) -> bool {
    app.canvas.secondary_release_max_drag > SECONDARY_CLICK_MAX_DRAG || at.distance(press) > SECONDARY_CLICK_MAX_DRAG
}

/// Read Mode: the reading columns, with the page-turn row under them.
fn show_reading(app: &mut WordApp, ui: &mut Ui, layout: &Arc<DocLayout>, full: Rect, metrics: &ReadingMetrics) {
    let zoom = app.session.view.read_zoom.clamp(0.75, 1.5);
    let paper = DataColor::new(paper_color(app));
    let columns = Rect::from_min_max(full.min, pos2(full.max.x, (full.max.y - metrics.nav_bar).max(full.min.y)));
    let footer = Rect::from_min_max(pos2(full.min.x, columns.max.y), full.max);
    let mut state = std::mem::take(&mut app.canvas.reading);
    // Read Mode sizes its columns itself: no view scale to rasterise at.
    // Read Mode edits nothing, so no page is rendered in the pass.
    let source = source::WordPages::new(app, layout, false, None, None, None);
    let out = ReadingView::new(tl!("Document"), &source, &mut state, paper).zoom(zoom).show_at(ui, columns);
    // The page-turn row sits at the bottom right, as in v0.19.1 (the far end, so the bottom left in a right-to-left UI),
    // the page view's side margin in from the edge.
    let margin = Env::of(ui).tokens.space.inset.page_side;
    let footer = footer.shrink2(egui::vec2(margin, 0.0));
    let far = if crate::i18n::current().rtl() {
        egui::Layout::left_to_right(egui::Align::Center)
    } else {
        egui::Layout::right_to_left(egui::Align::Center)
    };
    let nav = ui
        .scope_builder(egui::UiBuilder::new().max_rect(footer).layout(far), |ui| {
            ReadingNav::new(&mut state, layout.pages.len()).position(true).action(tl!("Edit Document")).show(ui)
        })
        .inner;
    app.canvas.page_keys = source.into_keys();
    app.canvas.reading = state;
    app.canvas.shown = ShownPages { rect: columns, pages: Vec::new(), laid: Vec::new(), view: columns, canvas: Some(out.response.id) };
    app.canvas.viewed_page = None;
    app.canvas.read_first_visible = reading_page_start(layout, app.canvas.reading.column);
    app.canvas.scroll_to_caret = false;
    // The text menu stays available in Reading Mode (copying and looking things up): opened by
    // `ui.contextMenu`, or by a right click on the columns. The bar over it is off (`context_menu_visible`).
    let ask = app.canvas.context_request.take().or_else(|| {
        let r = &out.response;
        r.secondary_clicked().then(|| r.interact_pointer_pos()).flatten().map(ContextAsk::AtPointer)
    });
    let ask = ask.or_else(|| {
        // The reading response does not sense secondary clicks, so this raw gesture is the only
        // way to open the menu from closed state. Keep the modal, popup, origin and drag checks
        // below, but do not require an already-open menu (#10132 re-review).
        if app.modal_open() {
            return None;
        }
        let (at, press) = secondary_release_at(ui.ctx(), app.canvas.secondary_press_release_base, app.canvas.secondary_press_release_pending)?;
        if app.canvas.secondary_popup_presses.contains(&press) {
            return None;
        }
        if !out.response.rect.contains(at) || app.row_menu_body_contains(ui.ctx(), at) || app.popup_over_document_contains(ui.ctx(), at) {
            return None;
        }
        // Both the press and the release must belong to the document surface: a gesture that
        // starts on the ribbon and ends over the reading columns must not move the open menu
        // (#10132 review 6322943177). A stationary document click keeps both points inside.
        if !out.response.rect.contains(press) || app.row_menu_body_contains(ui.ctx(), press) || app.popup_over_document_contains(ui.ctx(), press) {
            return None;
        }
        // A drag from one document position to another is not a click: it must not retarget the
        // open menu. Stationary clicks and long stationary holds keep press == release (#10132
        // re-review).
        if crate::canvas::secondary_drag_exceeded(app, at, press) {
            return None;
        }
        Some(ContextAsk::AtPointerTouched(at, secondary_release_idx(ui.ctx())?))
    });
    // Read Mode has no tool pass, so no `PageBody` sets the selection before the menu opens. Both
    // a fresh right click and the fallback that moves the open menu must select the clicked text,
    // or Copy and Lookup act on stale text. Hit-test the reading columns' own geometry.
    if let Some(ContextAsk::AtPointer(at)) | Some(ContextAsk::AtPointerTouched(at, _)) = ask {
        let pages = reading::reading_pages(layout, columns, zoom, metrics.column_gap, app.canvas.reading.column, crate::i18n::current().rtl());
        input::select_secondary_text(app, layout, &pages, at);
    }
    context_menu::show(app, ui, &out.response, ask);
    if nav.action {
        let _ = app.run("view.printLayout", json!({}));
    }
}

/// Render the document canvas for the current frame: the pages (or Read Mode's columns) and everything over them.
pub fn show(app: &mut WordApp, ui: &mut Ui) {
    // Secondary press tracking runs once at the top of `window_ui`, with this window's state
    // installed, before the navigation pane and canvas fallbacks read it (#10132 review).
    let full = ui.available_rect_before_wrap();
    let Some(metrics) = reading_metrics::read(ui) else { return };
    let side = app.canvas.page_side.unwrap_or(0.0);
    let layout = prepare_layout(app, full, &metrics, side, ui.ctx());
    if app.session.view.read_mode {
        show_reading(app, ui, &layout, full, &metrics);
    } else {
        show_pages(app, ui, &layout, full);
    }
}

/// The page view and everything shown over it.
fn show_pages(app: &mut WordApp, ui: &mut Ui, layout: &Arc<DocLayout>, full: Rect) {
    // The document's layout the pages are drawn from: the pass's keys and press run inside the page view, after the
    // pages took it.
    let laid_before = app.session.layout();
    let mut state = std::mem::take(&mut app.canvas.view);
    sync_view_state(app, &mut state);
    let before = (state.zoom, state.fit);
    if app.canvas.nav_to_caret {
        app.canvas.nav_to_caret = false;
        let c = layout.caret_on(&preview_sel(app).unwrap_or(app.session.sel_ends()).focus, app.session.page_hint);
        if let Some(c) = c
            && let Some(page) = layout.pages.get(c.page)
        {
            state.go_to = Some(GoTo::Top { page: c.page, fraction: f64::from(c.top / page.h.max(1.0)) });
            state.current = c.page;
        }
    }
    // Scrolling the partner window did (Synchronous Scrolling, #322), in screen points at this zoom.
    let scale = state.zoom * f64::from(PX_PER_PT);
    let synced = f64::from(std::mem::take(&mut app.canvas.sync_in)) * scale;
    state.offset.1 += synced;
    let held = hold_scroll_for_preview(app, &mut state.offset);
    let started_at = state.offset.1;

    let caret = layout.caret_on(&preview_sel(app).unwrap_or(app.session.sel_ends()).focus, app.session.page_hint);
    if let Some(c) = &caret
        && !app.session.selects_whole_story()
    {
        app.session.page_hint = c.page;
    }
    let dim_body = dims_body(app, layout);
    let hidden = crate::objects::dragged_off_page(app.canvas.object_gesture.as_ref());
    let selected = selection_page_rects(app, layout);
    let areas = mark_areas(app, layout, &selected);
    let bodies = app.canvas.cached_page_bodies(layout);
    let show_rulers = app.session.view.ruler
        && app.session.view.mode == wordcraft_layout::ViewMode::Print
        && crate::chrome::Screen::of(&app.session.view) == crate::chrome::Screen::Normal;
    let options =
        LayoutOptions { markup: f64::from(markup_width(app)), min_columns: if app.session.view.multi_page { 2 } else { 1 }, ..LayoutOptions::WORD };
    let paper = DataColor::new(paper_color(app));
    let source = source::WordPages::new(app, layout, dim_body, hidden, Some(scale as f32), caret.as_ref().map(|c| c.page));
    // The describer owns its snapshot, as the source does, so the page view can hold it while the body edits the app.
    let described = preview_sel(app).unwrap_or(app.session.sel_ends()).clone();
    let describer = crate::a11y::DocumentDescriber::new(source.doc(), layout.clone(), (described.anchor.clone(), described.focus.clone()));
    let regions = crate::table_pen::regions(app, layout);

    let mut tool_response: Option<ToolHostResponse> = None;
    let mut strip_click: Option<Pos2> = None;
    let mut caret_after = None;
    let mut body_rect = full;
    let mut body_view = None;
    let mut ran = false;
    let mut fix = ScrollFix::default();
    // The caret the follow wants whose page the pass did not place: its page, the page's height and the caret.
    let mut unplaced = None;
    // The page answers for the linked Cut and Copy while it has focus: with nothing selected they are inactive, so the
    // ribbon, the context menu and the command search grey them as production did.
    let inactive_edits = [(EditCommand::Cut, "edit.cut"), (EditCommand::Copy, "edit.copy")]
        .into_iter()
        .filter(|(_, id)| !crate::app::command_board::command_enabled(app, id))
        .fold(EditSet::NONE, |set, (command, _)| set.with(command));
    let animations = app.animations_on();
    let out = PageView::new(tl!("Document"), &source, &mut state, paper)
        .options(options)
        // Hide White Space cuts each page to its text area: without the bodies the pages show whole.
        .bodies(&bodies)
        .navigation(navigation_options(animations))
        .editor(craft::ui::primitives::EditorPurpose::Text)
        .keeps_tab(true)
        .inactive_edits(inactive_edits)
        .rulers(show_rulers)
        .snap(crate::objects::snap(app, layout))
        .tool_regions(regions)
        .access(&describer)
        .show(ui, |ui, body| {
            body_rect = body.rect;
            body_view = Some(body.view);
            // Canvas controls take their presses first, then the tool host runs, then the caret shows over them.
            TextMarks::over(body.pages).areas(&areas).show_at(ui, body.rect);
            comment_mark::show(app, ui, layout, body);
            gridlines::show(app, ui, layout, body);
            hf_boundary::show(app, ui, layout, body);
            crate::content_controls::show(app, ui, layout, body);
            strip_click = equation_frame::show(app, ui, layout, body);
            crate::crop::show(app, ui, layout, body);
            crate::objects::show(app, ui, layout, body);
            // Shown after the selection areas: across controls the later one is on top of a press, and a border
            // beats the area it lies in (the engine's `target_at` answers none where a border is).
            crate::table_mouse::show(app, ui, layout, body);
            crate::table_resize::show(app, ui, layout, body);
            crate::ink::show(app, ui, layout, body);
            crate::dialogs_smart_art::frame_button(app, ui, body.pages, layout);
            if let Some(pass) = body.pass {
                ran = true;
                let response = run_page_tool(app, ui, layout, body, pass);
                // A right click the page tool left asks for the menu: what it clicked becomes the selection first, so
                // the menu acts on it (the page tool takes the primary button only).
                if let Some(request) = response.context.filter(|r| !matches!(r.source, ContextSource::Key)) {
                    input::handle_secondary_selection(app, body, layout, request.at);
                }
                tool_response = Some(response);
                caret::paint_caret(app, ui, pass, body, Env::of(ui).motion.mode);
                // This pass's keys and press have moved the caret: follow it, not the one from before the pass.
                let fresh = app.session.layout();
                caret_after = fresh.caret_on(&preview_sel(app).unwrap_or(app.session.sel_ends()).focus, app.session.page_hint);
                if app.canvas.scroll_to_caret
                    && !held
                    && let Some(c) = &caret_after
                {
                    match body.pages.iter().find(|p| p.page == c.page) {
                        Some(placed) => {
                            let s = placed.scale as f32;
                            let top_left = placed.to_screen(Point::new(f64::from(c.x), f64::from(c.top)));
                            let r = Rect::from_min_size(top_left, vec2((c.width * s).max(2.0), c.height * s)).expand2(vec2(40.0, 60.0));
                            fix.delta = (
                                overshoot((r.min.x, r.max.x), (body.rect.min.x, body.rect.max.x)),
                                overshoot((r.min.y, r.max.y), (body.rect.min.y, body.rect.max.y)),
                            );
                        }
                        None => {
                            let h = fresh.pages.get(c.page).map_or(1.0, |p| p.h.max(1.0));
                            fix.go_to = Some((c.page, f64::from(c.top / h)));
                            unplaced = Some((c.page, h, *c));
                        }
                    }
                }
                // The mini toolbar's anchor is settled in the pass that shows it. Anchor only to visible
                // selection geometry, and to the live selection while a preview moves the text.
                let anchor_rects = if app.canvas.command_previewed.is_some() {
                    live_selection_screen_rects(app, body.pages)
                } else {
                    screen_rects(&selected, body.pages)
                };
                app.canvas.mini_anchor = crate::mini_toolbar::visible_anchor(anchor_rects, body.view.rect, crate::mini_toolbar::starts_rtl(app));
                // The bar is its own floating layer: shown after the host, it keeps its buttons' presses (S-L410).
                crate::mini_toolbar::show(app, ui, body);
            }
        });
    let caret = caret_after.or(caret);
    app.canvas.page_keys = source.into_keys();
    let side = out.spacing.side as f32;
    if side.is_finite() {
        let side = side.max(0.0);
        if app.canvas.page_side.is_none_or(|prev| (prev - side).abs() > 0.01) {
            app.canvas.page_side = Some(side);
            if app.session.view.mode == wordcraft_layout::ViewMode::Web {
                app.canvas.web_force_reflow = true;
                ui.ctx().request_discard("page view side gutter changed");
                if !ui.ctx().will_discard() {
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    // This pass's own input changed the document under the pages it drew: run the pass again, so the frame that
    // delivers a key paints its text (production laid out and painted in the one pass) rather than the next frame.
    if ran && !Arc::ptr_eq(&laid_before, &app.session.layout()) {
        ui.ctx().request_discard("the page's input changed the document");
    }
    // The caret's page was not placed this pass: the whole layout says where it lies on screen, so the follow moves the
    // view by the same margin rule as for a placed page, from whichever side the caret is on.
    if let Some((page, page_h, c)) = unplaced
        && let Some(rect) = laid_rects(&out).get(page).copied()
    {
        let s = rect.height() / page_h;
        let top_left = rect.min + vec2(c.x * s, c.top * s);
        let r = Rect::from_min_size(top_left, vec2((c.width * s).max(2.0), c.height * s)).expand2(vec2(40.0, 60.0));
        fix.delta =
            (overshoot((r.min.x, r.max.x), (body_rect.min.x, body_rect.max.x)), overshoot((r.min.y, r.max.y), (body_rect.min.y, body_rect.max.y)));
        fix.go_to = None;
    }
    // A jump to a page that was not placed at all (`go_to`) puts the caret's line at the view's top edge: the follow
    // stays on for the next pass, where the page is placed, so the caret ends with the same margin as any other follow.
    // While the body's rect is still settling (the chrome around the page is measured over the first passes) the follow
    // waits, and moves the view once against the rect the page keeps: a move made against a passing rect would leave the
    // caret where that rect put it.
    if ran && app.canvas.shown.rect != body_rect {
        fix = ScrollFix::default();
        ui.ctx().request_repaint();
    } else if ran && fix.go_to.is_none() {
        app.canvas.scroll_to_caret = false;
    }

    // The scroll position the body asked for takes effect on the state the pass stored.
    let moved_by_user = state.offset.1 - started_at;
    if fix.delta != (0.0, 0.0) {
        state.offset.0 += fix.delta.0;
        state.offset.1 += fix.delta.1;
        ui.ctx().request_repaint();
    }
    if let Some(go) = fix.go_to {
        state.go_to = Some(GoTo::Top { page: go.0, fraction: go.1 });
        ui.ctx().request_repaint();
    }
    // Dragging a selection past the view's edge scrolls on.
    if let Some(step) = tool_response.as_ref().and_then(|r| r.scroll)
        && let Some(view) = body_view
    {
        let mut v = view;
        // The bounds are in document units: the layout's screen points over the view's points per unit.
        let per_unit = v.zoom.max(f64::EPSILON);
        let size = Size::new(out.layout.size.width / per_unit, out.layout.size.height / per_unit);
        if Autoscroll::scroll(&mut v, step, size).is_some() {
            // The view moved in document units; the state keeps screen points.
            state.offset.0 += (v.center.x - view.center.x) * view.zoom;
            state.offset.1 += (v.center.y - view.center.y) * view.zoom;
            ui.ctx().request_repaint();
        }
    }
    // The partner window follows this window's own scrolling, not a zoom's.
    let zoomed = (state.zoom - before.0).abs() > 1e-9 || state.fit != before.1;
    if !zoomed && scale > 0.0 {
        app.canvas.sync_out += (moved_by_user / scale) as f32;
    }
    // A zoom the framework made (wheel, pinch) goes to the session; a fit shows its own zoom.
    if zoomed && state.fit == Fit::None {
        let pct = (state.zoom * 100.0).round().clamp(10.0, 500.0);
        let _ = app.run("view.zoom", json!({"value": pct}));
    } else {
        sync_fit_zoom(app, state.zoom);
    }
    let caret_span = caret.as_ref().and_then(|c| {
        let r = out.layout.rects.get(c.page)?;
        let h = f64::from(layout.pages.get(c.page)?.h.max(1.0));
        let s = r.height() / h;
        let top = r.y0 + f64::from(c.top) * s;
        Some((c.page, top, top + f64::from(c.height) * s))
    });
    // The layout's y at the top edge of the area the pages show in (inside the rulers), from where a placed page lands:
    // the view's offset is not that edge, and a page whose last points lie above it is out of view.
    let view_area = body_view.map_or(body_rect, |v| v.rect);
    let top =
        out.pages.first().and_then(|p| Some(out.layout.rects.get(p.page)?.y0 - f64::from(p.rect.min.y - view_area.min.y))).unwrap_or(state.offset.1);
    app.canvas.viewed_page = Some(viewed_page(caret_span, top, &out.layout, f64::from(view_area.height())));
    // A window's page has the keyboard from its first pass (production's `want_focus` started on), so typing lands
    // without a click; a modal dialog keeps the keyboard until it closes.
    let view_rect = body_view.map_or(body_rect, |v| v.rect);
    // The same places two passes running: the view is at rest, and these are the places pictures are made for.
    let placed = |pages: &[PlacedPage]| pages.iter().map(|p| (p.page, p.rect)).collect::<Vec<_>>();
    let now = placed(&out.pages);
    // A pass that placed no page (a key's edit pass) is not a rest: clearing the places would make the pictures
    // that pass asks for the unsized ones, and the next pass's sized ones render all over again.
    if !now.is_empty() && now == placed(&app.canvas.shown.pages) && now != app.canvas.settled_pages {
        app.canvas.settled_pages = now;
        // The pictures of the places just settled are made on the next pass.
        ui.ctx().request_repaint();
    }
    app.canvas.shown =
        ShownPages { rect: body_rect, pages: out.pages.clone(), laid: laid_rects(&out), view: view_rect, canvas: Some(out.canvas.response.id) };
    if app.canvas.focus_pending && !app.modal_open() {
        let ctx = ui.ctx().clone();
        app.canvas.focus_page(&ctx);
    }
    app.canvas.resident_pictures = out.resident_pictures();
    app.canvas.view = state;
    if out.toggle_white_space {
        let _ = app.run("view.hideWhiteSpace", json!({"value": !app.session.view.hide_white_space}));
    }

    dismiss_balloon_on_canvas_click(app, &out);
    // A press in the document brings back a mini toolbar a click outside it put away (S-L414).
    if let craft::behavior::PressPhase::Down { start, .. } = &out.canvas.press.phase
        && start.button == craft::behavior::PointerButton::Primary
    {
        app.canvas.mini_dismissed = None;
    }
    balloons::balloons(app, ui, &out, layout);
    if show_rulers {
        rulers::page_rulers(app, ui, &out, layout);
    } else if app.canvas.table_resize.as_ref().is_some_and(crate::table_resize::ResizeDrag::on_ruler) {
        // Hidden rulers can't finish a border drag they started: drop it with its preview.
        app.canvas.table_resize = None;
    }
    // The one context-menu ask of the pass: Shift+F10 or `ui.contextMenu` (below the caret), a click on the equation
    // frame's options strip, then the tool host's own request by how it was asked for.
    let ask = app.canvas.context_request.take().or_else(|| strip_click.map(ContextAsk::AtPointer));
    let ask = ask.or_else(|| {
        let request = tool_response.as_ref()?.context?;
        Some(match request.source {
            ContextSource::Key => ContextAsk::AtCaret,
            _ => ContextAsk::AtPointer(request.at),
        })
    });
    let ask = ask.or_else(|| {
        if !app.canvas.context_menu_open || app.modal_open() {
            return None;
        }
        let (at, press) = secondary_release_at(ui.ctx(), app.canvas.secondary_press_release_base, app.canvas.secondary_press_release_pending)?;
        if app.canvas.secondary_popup_presses.contains(&press) {
            return None;
        }
        // A popup that opened during the hold must own the release: Read Mode already rejects a
        // press/release under an overlay, so Page View must too (#10132 re-review).
        if !out.canvas.response.rect.contains(at) || app.row_menu_body_contains(ui.ctx(), at) || app.popup_over_document_contains(ui.ctx(), at) {
            return None;
        }
        // Both press and release must start on the document, not on the ribbon (#10132 review
        // 6322943177). A stationary click on the document keeps both inside the canvas.
        if !out.canvas.response.rect.contains(press) || app.row_menu_body_contains(ui.ctx(), press) || app.popup_over_document_contains(ui.ctx(), press) {
            return None;
        }
        // A secondary drag must not retarget the menu; only a stationary click qualifies
        // (#10132 re-review). Long stationary holds keep press == release and stay eligible.
        if crate::canvas::secondary_drag_exceeded(app, at, press) {
            return None;
        }
        // The tool path set the clicked text as the selection when the menu first opened. The
        // fallback moves the menu on a second right click, so do the same here or menu commands
        // would act on the first click's text.
        input::select_secondary_text(app, &layout, &out.pages, at);
        Some(ContextAsk::AtPointerTouched(at, secondary_release_idx(ui.ctx())?))
    });
    context_menu::show(app, ui, &out.canvas.response, ask);
}

#[cfg(test)]
mod tests;
