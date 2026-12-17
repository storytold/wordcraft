use std::borrow::Cow;
use std::hash::{Hash, Hasher};

use craft::behavior::{DisplayOrder, EditEvent, ItemSource, Selection, SelectionChange, keyed};
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{Bind, CollectionEvent, Entry, ListDrag, Props, ReorderMove, ReorderRule, SelectMode, Show, ShowCollection};
use craft::ui::display::Text;
use craft::ui::list::{List, ListRow, RowEvent, TreeLeaves};
use craft::ui::menu::Menu;
use craft::ui::primitives::Span;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use craft::ui::text::TextField;
use egui::{Pos2, Rect, Sense, Ui, vec2};
use serde_json::{Value, json};
use wordcraft_doc::numbering::{Counters, LevelSuffix};
use wordcraft_doc::section::NumFormat;
use wordcraft_doc::{Document, Path, Pos, StoryRef};

use super::WordApp;

/// The Navigation pane's tabs: the `nav_tab` value and the label's catalog key, in order.
const TABS: [(&str, &str); 3] = [("headings", "Headings"), ("pages", "Pages"), ("results", "Results")];

/// A row's place and its text, as the keyed source of a flat list reads them.
type Place = (usize, String);

/// A slice of rows as a collection source: the key of a row is its place.
fn places(rows: &[Place]) -> impl ItemSource<usize> + '_ {
    keyed(rows, |row: &Place| row.0).with_text(|row: &Place| Cow::Borrowed(row.1.as_str()))
}

/// Draws the Navigation pane: search box and tabs, page list, find results and heading outline.
pub(super) fn nav(app: &mut WordApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    // The opening touch is cleared at window scope in `app.rs` (before panes are drawn), so it is
    // dropped even when this pane is hidden (#10132 re-review).
    search(app, ui, &ctx);
    tabs(app, ui);
    match app.ui.nav_tab.as_str() {
        "pages" => pages(app, ui),
        "results" => results(app, ui),
        _ => headings(app, ui, &ctx),
    }
}

/// The search field. Ctrl+F with text selected searches for it, as Word does (a selection within one line, at
/// most 255 characters): the text is the field's and the field takes focus with it selected. The search runs as
/// the user types; an edit event that carries the text already searched for runs nothing.
fn search(app: &mut WordApp, ui: &mut Ui, ctx: &egui::Context) {
    let qid = app.window_id("nav_query");
    let field = app.window_id("nav_query_field");
    let stored = ui.data(|d| d.get_temp::<String>(qid)).unwrap_or_default();
    // Kept until a pass takes the focus request: a measuring run moves no focus (`focus::request` is `false` there),
    // and the pane's first drawing after Ctrl+F opened it may be one.
    let focus = app.nav_search_focus;
    let picked = focus.then(|| app.session.selected_text()).filter(|t| !t.is_empty() && !t.contains(['\n', '\r']) && t.chars().count() <= 255);
    let shown = picked.clone().unwrap_or_else(|| stored.clone());
    let out = TextField::search(tl!("Search document").to_owned(), Bind::given(shown.clone())).id(field).select_all(focus).show(ui);
    if focus && focus::request(ctx, FocusTarget::Id(field)) {
        app.nav_search_focus = false;
    }
    let mut q = shown;
    for event in out.events.iter() {
        match event {
            EditEvent::Update { value, .. } => q = value.clone(),
            EditEvent::Commit { after, .. } | EditEvent::Set { after, .. } => q = after.clone(),
            _ => {}
        }
    }
    if picked.is_some() || q != stored {
        app.ui.nav_tab = "results".into();
        app.nav_query = q.clone();
        ui.data_mut(|d| d.insert_temp(qid, q.clone()));
        if !q.is_empty() {
            let _ = app.session.run("edit.find", &json!({"text": q}));
            app.nav_results_gen = Some(app.session.find.results_gen);
        } else {
            app.session.find.clear_results();
            app.nav_results_gen = None;
        }
    }
}

fn tabs(app: &mut WordApp, ui: &mut Ui) {
    let labels: Vec<Place> = TABS.iter().enumerate().map(|(at, (_, label))| (at, tl!(label).to_owned())).collect();
    let shown = TABS.iter().position(|(key, _)| *key == app.ui.nav_tab).unwrap_or(0);
    let out = TabStrip::new(tl!("Navigation views").to_owned())
        .kind(TabKind::Panel)
        .shown(shown)
        .show_items(ui, &places(&labels), &mut |key, _| Tab::new(labels.get(*key).map(|label| label.1.clone()).unwrap_or_default()));

    // A click or the keyboard arrives as a selection event; `out.picked` is only the overflow menu's pick.
    let clicked = out.response.events.iter().rev().find_map(|event| match event {
        CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => keys.last().copied(),
        _ => None,
    });
    if let Some((key, _)) = out.picked.or(clicked).and_then(|k| TABS.get(k)) {
        app.ui.nav_tab = (*key).into();
    }
}

/// The key a selection event picked, if it picked one row.
fn picked_row(event: &CollectionEvent<usize, RowEvent>) -> Option<usize> {
    match event {
        CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => keys.first().copied(),
        CollectionEvent::Activate(key) => Some(*key),
        _ => None,
    }
}

/// The heading the pane marks as current. A range selection begins in the section the user is
/// working in; using its focus would mark the *next* section when a whole section was selected up
/// to the next heading's start (V1.4 bug, preserved from the old pane).
fn nav_current(items: &[(Path, u8, String)], sel: &wordcraft_engine::Selection) -> Option<usize> {
    let start = sel.ordered().0;
    items.iter().rposition(|(path, ..)| *path <= start.path)
}

/// The `before` path for a whole-section move. `ReorderMove::to` counts the rows left after the
/// dragged rows are taken out; the engine's `nav.move` wants the path of the row to land before,
/// with `null` meaning the end of the document.
fn move_before(shown: &[usize], items: &[(Path, u8, String)], moved: &ReorderMove<usize>) -> Value {
    let remaining: Vec<usize> = shown.iter().copied().filter(|i| !moved.keys.contains(i)).collect();
    remaining.get(moved.to).map(|i| json!(items[*i].0.0)).unwrap_or(Value::Null)
}

/// The collapsed headings' old paths paired with their own paragraph block, captured before a
/// path-shifting command. A move/cut/delete reorders, removes, or inserts `Arc<Block>`s but leaves
/// the surviving ones identical, so the pointer is a stable identity for the heading the reader
/// collapsed. Unlike `(level, text, occurrence)` it survives level changes, generated numbering
/// and equal-heading reordering (#10132 re-review). Using the paragraph's own block -- not its
/// containing table -- also survives the `Arc::make_mut` clone of a cell's shared table.
fn collapsed_block_ptrs(app: &WordApp) -> Vec<(Path, *const wordcraft_doc::Block)> {
    app.ui.nav_collapsed
        .iter()
        .filter_map(|p| {
            let b = app.session.doc.container(StoryRef::Body, p)?.get(p.last())?;
            Some((p.clone(), std::sync::Arc::as_ptr(b) as *const wordcraft_doc::Block))
        })
        .collect()
}

/// Every body paragraph's full path keyed by its block pointer, including paragraphs inside
/// tables, so a nested heading can be re-resolved after an in-cell reorder or a table clone.
fn block_paths(doc: &wordcraft_doc::Document) -> std::collections::HashMap<*const wordcraft_doc::Block, Path> {
    use std::collections::HashMap;
    let mut by_ptr = HashMap::new();
    for path in doc.para_paths(StoryRef::Body) {
        if let Some(b) = doc.container(StoryRef::Body, &path).and_then(|blocks| blocks.get(path.last())) {
            by_ptr.insert(std::sync::Arc::as_ptr(b) as *const wordcraft_doc::Block, path);
        }
    }
    by_ptr
}

/// Re-key the captured heading paths to their blocks' new full paths. Surviving blocks follow
/// their identity; a cut or deleted block has no pointer in the new document and drops its state.
/// Removals and insertions are separate passes so a swap cannot erase one heading's new path as
/// another's old path (#10132 re-review).
fn remap_collapsed_after_edit(app: &mut WordApp, before: &[(Path, *const wordcraft_doc::Block)]) {
    let by_ptr = block_paths(&app.session.doc);
    let remapped: Vec<Path> = before
        .iter()
        .filter_map(|(_, ptr)| by_ptr.get(ptr).cloned())
        .collect();
    for (old, _) in before {
        app.ui.nav_collapsed.remove(old);
    }
    for new in remapped {
        app.ui.nav_collapsed.insert(new);
    }
}

/// The secondary release in this pass, when a context menu was opened by a right click. A
/// collection's context request reports the row's rect, not the pointer: anchoring at that rect
/// puts the menu at the row's left edge instead of under the pointer the user clicked.
fn secondary_release_at(ctx: &egui::Context) -> Option<(usize, Pos2)> {
    ctx.input(|i| {
        i.events.iter().enumerate().rev().find_map(|(idx, event)| match event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: false, .. } => Some((idx, *pos)),
            _ => None,
        })
    })
}

/// The secondary press that precedes `release_idx` in this frame, if any. Retargeting an open menu
/// must also check where the gesture started: a drag from the search field onto a heading is not a
/// right click on that heading (#10132 review finding 4907628739).
fn secondary_press_before(ctx: &egui::Context, release_idx: usize) -> Option<(usize, Pos2)> {
    ctx.input(|i| {
        // Focus loss drops the gesture: only a press after the last cancellation may pair with
        // this release. A press after focus returns is still eligible (#10132 local review).
        let after_focus_loss = i.events[..release_idx].iter().rposition(|e| matches!(e, egui::Event::WindowFocused(false))).map_or(0, |idx| idx + 1);
        i.events[after_focus_loss..release_idx].iter().enumerate().rev().find_map(|(idx, event)| match event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: true, .. } => Some((after_focus_loss + idx, *pos)),
            _ => None,
        })
    })
}

/// A secondary press held from an earlier frame and consumed by this frame's release, as recorded
/// by the canvas tracker before any pane draws. A completed click leaves the base populated but
/// clears `secondary_press_release_pending`; reusing that stale base could retarget a
/// keyboard-opened Section menu without a new click (#10132 local review).
fn held_secondary_press(app: &WordApp, ctx: &egui::Context, release_idx: usize) -> Option<Pos2> {
    // The stored base is from before this batch. A focus loss before the release invalidates it
    // too, not just a press found in `i.events`; otherwise an unrelated old press could retarget
    // the Section menu (#10132 local review).
    let cancelled = ctx.input(|i| i.events[..release_idx].iter().any(|e| matches!(e, egui::Event::WindowFocused(false))));
    if cancelled {
        return None;
    }
    app.canvas.secondary_press_release_pending.then(|| app.canvas.secondary_press_release_base.map(|(pos, _)| pos)).flatten()
}

/// A heading's context menu. The menu is opened by the list's context request and kept across
/// passes in `id`'s temp slot, like the style pane's row menu. It hangs from a 1x1 point at the
/// request instead of the whole list: otherwise the list itself is the menu's "outside" zone and
/// Section-menu state: the originating heading's path, the screen position, whether the menu came
/// from a pointer, and the outline hash it was opened against. egui keys temporary data by type,
/// so the app's outside-release fallback must use this exact type to find and clear it.
pub(crate) type SectionMenuState = (Path, Pos2, bool, u64);

/// Clear the section menu stored under `id`, returning whether one was present. The shared helper
/// keeps the pane and the app's fallback in step when the state type changes (#10132 review).
pub(crate) fn clear_section_menu_state(ctx: &egui::Context, id: egui::Id) -> bool {
    let present = ctx.data(|d| d.get_temp::<SectionMenuState>(id).is_some());
    if present {
        ctx.data_mut(|d| d.remove::<SectionMenuState>(id));
    }
    clear_section_menu_touch(ctx, id);
    present
}

/// Whether the navigation pane currently has a Section menu open under `id`.
pub(crate) fn section_menu_open(ctx: &egui::Context, id: egui::Id) -> bool {
    ctx.data(|d| d.get_temp::<SectionMenuState>(id).is_some())
}

/// The event index that opened this Section menu, if it came from a pointer in this frame. The
/// pane's own right-click uses a secondary event; treating the last primary release as its opener
/// let a later outside left click keep the menu open (#10132 review finding 4907628704).
pub(crate) fn section_menu_touch(ctx: &egui::Context, id: egui::Id) -> Option<usize> {
    ctx.data(|d| d.get_temp::<Option<usize>>(id.with("opening_touch"))).flatten()
}

fn set_section_menu_touch(ctx: &egui::Context, id: egui::Id, touch: Option<usize>) {
    let slot = id.with("opening_touch");
    ctx.data_mut(|d| {
        if let Some(touch) = touch {
            d.insert_temp(slot, Some(touch));
        } else {
            d.remove::<Option<usize>>(slot);
        }
    });
}

/// Drop the stored opening event at window scope, before panes are drawn. This must not live only
/// in `nav()`: hiding the Navigation pane after a menu opens would retain a stale touch from an
/// earlier batch, letting a later outside primary release satisfy `touch >= primary_idx` and skip
/// dismissal (#10132 re-review).
pub(crate) fn clear_section_menu_touch(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.remove::<Option<usize>>(id.with("opening_touch")));
}

/// The key that binds an open Section menu to the exact document/outline it opened on. The
/// document id and revision distinguish a document swap and an in-place reorder that leave the
/// heading tuples unchanged; the tuples themselves cover ordinary outline edits (#10132 review).
fn section_menu_key(app: &WordApp, items: &[(Path, u8, String)]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    app.session.document_id().hash(&mut hasher);
    app.session.rev().hash(&mut hasher);
    items.hash(&mut hasher);
    hasher.finish()
}

/// a primary click on a heading is swallowed instead of closing the menu.
fn heading_menu(
    ui: &mut Ui,
    label: &str,
    list: &egui::Response,
    asked: Option<(Path, Pos2, bool, Option<usize>)>,
    id: egui::Id,
    outline_key: u64,
) -> Option<(Path, &'static str)> {
    // Keep the heading's path, not its row number, and dismiss the menu if the outline changes
    // while it is open. Either guard keeps a destructive action from landing on the heading that
    // slid into the old row (#10132 review).
    let stored = ui.data(|d| d.get_temp::<SectionMenuState>(id));
    // A stale menu closes, but a fresh context request in the same frame wins: otherwise an
    // outline edit followed immediately by a right click would swallow the new menu.
    if asked.is_none() && stored.as_ref().is_some_and(|(_, _, _, key)| *key != outline_key) {
        ui.data_mut(|d| d.remove::<SectionMenuState>(id));
        return None;
    }
    let asked_present = asked.is_some();
    let asked_touch = asked.as_ref().and_then(|(_, _, _, touch)| *touch);
    let (path, at, from_pointer, key) = asked.map(|(path, at, from_pointer, _)| (path, at, from_pointer, outline_key)).or(stored)?;
    if asked_present {
        set_section_menu_touch(ui.ctx(), id, asked_touch);
    }
    let entries = || {
        vec![
            Entry::new("nav.select", tl!("Select Section").to_owned()),
            Entry::new("nav.copy", tl!("Copy Section").to_owned()),
            Entry::new("nav.cut", tl!("Cut Section").to_owned()),
            Entry::separator(),
            Entry::new("nav.promote", tl!("Promote").to_owned()),
            Entry::new("nav.demote", tl!("Demote").to_owned()),
            Entry::separator(),
            Entry::new("nav.remove", tl!("Delete Section").to_owned()),
        ]
    };
    // The context request names the list's id, so the anchor must keep it to fire. Its rect is
    // only the clicked point, which is all the overlay may protect from a dismissal click.
    let opener = ui.interact(Rect::from_center_size(at, vec2(1.0, 1.0)), list.id, Sense::hover());
    // Right clicks hang at the framework's pointer anchor, which is where the user actually
    // clicked. A key request has no pointer, so map its screen point into the opener's layer.
    let anchor = if from_pointer {
        Anchor::Pointer
    } else {
        let at_layer = ui.ctx().layer_transform_to_global(opener.layer_id).map_or(at, |xf| xf.inverse() * at);
        Anchor::Point(at_layer)
    };
    let menu = Menu::context(label.to_owned(), &opener).id(id).anchor(anchor).pick(ui, &entries());
    if menu.closed.is_some() {
        clear_section_menu_state(ui.ctx(), id);
    } else {
        ui.data_mut(|d| d.insert_temp(id, (path.clone(), at, from_pointer, key)));
    }
    menu.picked.map(|picked| (path, picked))
}

fn pages(app: &mut WordApp, ui: &mut Ui) {
    let labels: Vec<Place> = app
        .session
        .layout()
        .pages
        .iter()
        .enumerate()
        .map(|(at, p)| (at, crate::i18n::fmt(tl!("Page {page}"), &[("page", &p.number.to_string())])))
        .collect();
    let out = List::<usize>::new(tl!("Pages").to_owned())
        .natural_height(true)
        .select(SelectMode::Single)
        .selection(Bind::given(Selection::single(app.session.page_hint)))
        .show_items(ui, &places(&labels), &mut |key, _| ListRow::new(labels.get(*key).map(|label| label.1.clone()).unwrap_or_default()));
    for page in out.events.iter().filter_map(picked_row) {
        let _ = app.run("edit.goto", json!({"page": page + 1}));
    }
}

/// One find result: the row's text with the hit marked, as the spans of its label.
struct Hit {
    text: String,
    spans: Vec<Span<'static>>,
}

/// Whether `app.session.find.results` comes from the Navigation pane's current search (#9684, #9698).
pub(crate) fn results_match(app: &WordApp) -> bool {
    !app.nav_query.is_empty() && app.nav_query == app.session.find.query && app.nav_results_gen == Some(app.session.find.results_gen)
}

fn results(app: &mut WordApp, ui: &mut Ui) {
    let results = if results_match(app) { app.session.find_results().to_vec() } else { Vec::new() };
    Text::new(format!("{} results", results.len())).show(ui);
    // Each hit with its surrounding text, the hit itself marked.
    let mut hits: Vec<Hit> = Vec::new();
    for (a, b) in results.iter().take(500) {
        let Some(p) = app.session.doc.para_at(a) else { continue };
        let from = p.clamp(a.off.saturating_sub(30));
        let to = p.clamp((b.off + 40).min(p.len())).max(from);
        let start = p.clamp(a.off).clamp(from, to);
        let end = p.clamp(b.off).clamp(start, to);
        let part = |range: std::ops::Range<usize>| p.text.get(range).unwrap_or("").to_owned();
        let (before, hit, after) = (part(from..start), part(start..end), part(end..to));
        let text = format!("{before}{hit}{after}");
        // PLAN: assumed `Span::new(impl Into<Cow<'a, str>>)` and `ListRow::label_spans(Vec<Span<'static>>)` (chrome-w5, S-L267)
        let spans = vec![Span::new(before), Span::new(hit).highlight(), Span::new(after)];
        hits.push(Hit { text, spans });
    }
    let rows: Vec<Place> = hits.iter().enumerate().map(|(at, hit)| (at, hit.text.clone())).collect();
    let out = List::<usize>::new(tl!("Results").to_owned()).natural_height(true).select(SelectMode::Single).show_items(
        ui,
        &places(&rows),
        &mut |key, _| match hits.get(*key) {
            Some(hit) => ListRow::new(hit.text.clone()).label_spans(hit.spans.clone()),
            None => ListRow::new(String::new()),
        },
    );
    for at in out.events.iter().filter_map(picked_row) {
        if let Some((a, b)) = results.get(at) {
            let _ = app.run("select.range", json!({"anchor": a, "focus": b}));
        }
    }
}

/// The outline as a tree source: the headings that show (none under a collapsed one), each keyed by its place in
/// the list of all headings.
struct Outline<'a> {
    items: &'a [(Path, u8, String)],
    shown: Vec<usize>,
    has_children: Vec<bool>,
    open: Vec<bool>,
}

impl<'a> Outline<'a> {
    fn new(app: &WordApp, items: &'a [(Path, u8, String)]) -> Self {
        // A heading has children when the next heading is a deeper level (#1997).
        let has_children: Vec<bool> = items.iter().enumerate().map(|(i, (_, lv, _))| items.get(i + 1).is_some_and(|n| n.1 > *lv)).collect();
        let open: Vec<bool> = items.iter().enumerate().map(|(i, (p, _, _))| !(has_children[i] && app.ui.nav_collapsed.contains(p))).collect();
        // Everything of a deeper level under a collapsed heading is hidden.
        let mut hide_below: Option<u8> = None;
        let mut shown = Vec::new();
        for (i, (_, lv, _)) in items.iter().enumerate() {
            if hide_below.is_some_and(|h| *lv > h) {
                continue;
            }
            hide_below = (!open[i]).then_some(*lv);
            shown.push(i);
        }
        Outline { items, shown, has_children, open }
    }
}

impl DisplayOrder<usize> for Outline<'_> {
    fn len(&self) -> usize {
        self.shown.len()
    }

    fn key(&self, at: usize) -> usize {
        self.shown.get(at).copied().unwrap_or(usize::MAX)
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        self.shown.iter().position(|i| i == key)
    }

    fn depth(&self, at: usize) -> usize {
        self.shown.get(at).and_then(|i| self.items.get(*i)).map_or(0, |item| usize::from(item.1))
    }

    fn has_children(&self, at: usize) -> bool {
        self.shown.get(at).and_then(|i| self.has_children.get(*i)).copied().unwrap_or(false)
    }

    fn open(&self, at: usize) -> bool {
        self.shown.get(at).and_then(|i| self.open.get(*i)).copied().unwrap_or(true)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.shown.get(at).and_then(|i| self.items.get(*i)).map(|item| Cow::Borrowed(item.2.as_str()))
    }
}

impl ItemSource<usize> for Outline<'_> {}

fn headings(app: &mut WordApp, ui: &mut Ui, ctx: &egui::Context) {
    let items = nav_headings(&app.session.doc);
    if items.is_empty() {
        Text::new(tl!("Create an interactive outline of your document.\n\nIt's a great way to keep track of where you are or quickly move your content around.\n\nTo get started, go to the Home tab and apply Heading styles to the headings in your document.").to_owned()).show(ui);
        return;
    }
    let current = nav_current(&items, &app.session.sel);
    let outline = Outline::new(app, &items);
    // The tree's depth is relative to the shallowest heading in the document. A document whose
    // top level uses a custom style with outline level 1 (or whose first heading is Heading2)
    // still shows that level as the first tree level; otherwise its leaves miss the disclosure
    // column that `TreeLeaves::Aligned` reserves only at depth 0.
    let base_level = items.iter().map(|(_, level, _)| *level).min().unwrap_or(0);
    // A heading drag owns its expanded section, not just the grabbed row. Reject drops between
    // its children: `move_before` would otherwise return a child's path as the destination
    // (#10132 review).
    let sections: Vec<Vec<usize>> = (0..items.len())
        .map(|i| {
            let level = items[i].1;
            (i + 1..items.len()).take_while(|j| items[*j].1 > level).collect()
        })
        .collect();
    let out = List::<usize>::new(tl!("Headings").to_owned())
        .natural_height(true)
        .tree(true)
        .tree_leaves(TreeLeaves::Aligned)
        .select(SelectMode::Single)
        .reorder(ReorderRule::new())
        .can_drag(|_: &usize| true)
        .accepts(move |drag: &ListDrag<usize>, over: Option<&usize>, _: usize| {
            over.is_none_or(|row| !drag.keys.contains(row) && !drag.keys.iter().any(|key| sections.get(*key).is_some_and(|rows| rows.contains(row))))
        })
        .row_menu()
        .selection(Bind::given(current.map_or_else(Selection::default, Selection::single)))
        .show_items(ui, &outline, &mut |key, _| {
            let Some((_, level, text)) = items.get(*key) else { return ListRow::new(String::new()) };
            let row = ListRow::new(text.clone()).depth(usize::from(level.saturating_sub(base_level)));
            if outline.has_children.get(*key).copied().unwrap_or(false) { row.group(outline.open.get(*key).copied().unwrap_or(true)) } else { row }
        });
    let groups: Vec<usize> = (0..items.len()).filter(|i| outline.has_children.get(*i).copied().unwrap_or(false)).collect();
    let mut go = None;
    let secondary = secondary_release_at(ctx);
    let menu_id = app.window_id("nav_row_menu");
    // (heading, anchor, from pointer, opening event index) — the index belongs to this menu, never
    // to the canvas menu or to a primary release in the same batch.
    let mut asked: Option<(Path, Pos2, bool, Option<usize>)> = None;
    let mut moved = None;
    for event in &out.events {
        match event {
            CollectionEvent::Open(change) => {
                let targets = if change.all { groups.clone() } else { vec![change.key] };
                for i in targets {
                    let Some((path, ..)) = items.get(i) else { continue };
                    if change.open {
                        let _ = app.ui.nav_collapsed.remove(path);
                    } else {
                        let _ = app.ui.nav_collapsed.insert(path.clone());
                    }
                }
            }
            CollectionEvent::ContextMenu(request) => {
                // The collection names the row's rect point, not the pointer. For a real right
                // click, keep the row key but anchor the menu at the raw secondary release;
                // otherwise the 1x1 opener sits at the row corner and a later right click cannot
                // re-fire it, leaving the menu at the first pointer.
                let touch = request.pointer.and(secondary).map(|(idx, _)| idx);
                let (at, from_pointer) = secondary.map_or((request.at, false), |(_, at)| (at, true));
                if let Some((path, ..)) = items.get(request.key) {
                    asked = Some((path.clone(), at, from_pointer, touch));
                }
            }
            CollectionEvent::Reorder(EditEvent::Set { after, .. } | EditEvent::Commit { after, .. }) if !after.copy => moved = Some(after.clone()),
            _ => {
                if let Some(i) = picked_row(event) {
                    go = Some(i);
                }
            }
        }
    }
    // An already-open menu can absorb the secondary press, so the collection may not report a
    // fresh context request. Retarget only a real click on one shown row: both ends of the gesture
    // must lie on that row and be close together. A drag from the search field onto a heading has
    // a press outside every row and must not open the Section menu (#10132 review finding 4907628739).
    if asked.is_none()
        && !app.modal_open()
        && section_menu_open(ctx, menu_id)
        && let Some((release_idx, at)) = secondary
        && !app.row_menu_body_contains(ui.ctx(), at)
        && !app.popup_over_document_contains(ui.ctx(), at)
        && let Some(press) = secondary_press_before(ctx, release_idx).map(|(_, p)| p).or_else(|| held_secondary_press(app, ctx, release_idx))
        && !app.canvas.secondary_popup_presses.contains(&press)
        && !crate::canvas::secondary_drag_exceeded(app, at, press)
        && !app.row_menu_body_contains(ui.ctx(), press)
        && !app.popup_over_document_contains(ui.ctx(), press)
        && let Some(shown) = out.shown.iter().find(|shown| shown.rect.contains(at) && shown.rect.contains(press))
        && let Some((path, ..)) = items.get(shown.key)
    {
        asked = Some((path.clone(), at, true, Some(release_idx)));
    }
    if let Some(after) = moved
        && let Some((path, ..)) = items.get(after.key)
    {
        let before = move_before(&outline.shown, &items, &after);
        let collapsed = collapsed_block_ptrs(app);
        if app.run("nav.move", json!({"path": path.0, "before": before})).is_ok() {
            remap_collapsed_after_edit(app, &collapsed);
        }
        app.canvas.focus_page(ctx);
    }
    let outline_key = section_menu_key(app, &items);
    if let Some((path, picked)) = heading_menu(ui, tl!("Section"), &out.response, asked, menu_id, outline_key)
        && items.iter().any(|(item, ..)| item == &path)
    {
        // The menu takes focus away from the canvas; give it back so Command+C copies a section
        // selected by the menu (the V1.12 fix). Resolve by path, so an outline edit while the
        // menu was open cannot redirect a destructive action to another heading (#10132 review).
        // Cut/delete/move shift paragraph paths; promote/demote change only the level and leave
        // paths alone. Capture block identity before the command so collapse follows its heading
        // without depending on level, generated numbering or equal-heading order (#10132 re-review).
        let shifts_paths = matches!(picked, "nav.cut" | "nav.remove" | "nav.move");
        let collapsed = shifts_paths.then(|| collapsed_block_ptrs(app));
        if app.run(picked, json!({"path": path.0})).is_ok()
            && let Some(collapsed) = collapsed
        {
            remap_collapsed_after_edit(app, &collapsed);
        }
        app.canvas.focus_page(ctx);
    }
    if let Some((path, ..)) = go.and_then(|i| items.get(i)) {
        let _ = app.run("caret.set", json!({"pos": Pos { story: StoryRef::Body, path: path.clone(), off: 0 }}));
        // Align the chosen heading's page immediately against this pane, rather
        // than the indeterminate minimum movement from scroll_to_rect.
        app.canvas.nav_to_caret = true;
        app.canvas.scroll_to_caret = false;
        app.canvas.focus_page(ctx);
    }
}

/// The body's headings (paragraphs with an outline level) in document order, as (path, level,
/// text). A numbered heading starts with the number it shows (`2.1 Method`), as in Word.
pub(super) fn nav_headings(doc: &Document) -> Vec<(Path, u8, String)> {
    // Every numbered paragraph advances the list counters, headings or not.
    let mut counters = Counters::default();
    let mut items = Vec::new();
    // The paragraph before ended a section: the lists that start over there do (#7382).
    let mut section_ended = false;
    for path in doc.para_paths(StoryRef::Body) {
        if std::mem::take(&mut section_ended) {
            counters.section_break(&doc.numbering);
        }
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        section_ended = p.section.is_some();
        let rp = doc.styles.resolve_para(&p.props);
        let number = p
            .props
            .numbering
            .or(rp.numbering)
            .filter(|n| n.num != 0)
            .and_then(|n| counters.next_label(&doc.numbering, n.num, n.level))
            .filter(|(label, def)| !label.is_empty() && !matches!(def.format, NumFormat::Bullet | NumFormat::None));
        if let Some(lv) = rp.outline_level {
            if rp.style.starts_with("TOC") {
                continue;
            }
            let txt = p.plain_text().trim().to_string();
            // Word still lists a heading with no words when its automatic number is visible.
            // Only an empty heading with nothing to show is left out.
            if txt.is_empty() && number.is_none() {
                continue;
            }
            let txt = match number {
                Some((label, _)) if txt.is_empty() => label,
                Some((label, def)) if def.suffix == LevelSuffix::Nothing => format!("{label}{txt}"),
                Some((label, _)) => format!("{label} {txt}"),
                None => txt,
            };
            items.push((path, lv, txt));
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::{CharProps, Paragraph, para_block};

    fn outline_doc() -> Document {
        let para = |text: &str, style: &str| para_block(Paragraph::with_text(text, CharProps::default()).styled(style));
        let mut doc = Document::new();
        doc.body = vec![para("Parent heading", "Heading1"), para("Child heading", "Heading2"), para("Leaf heading", "Heading1")];
        doc
    }

    /// The same tree, but the document's shallowest outline level is 1: a custom heading style
    /// can resolve to that level, and Word still shows it as the first navigation level.
    fn shifted_outline_doc() -> Document {
        let para = |text: &str, level: u8| {
            let mut paragraph = Paragraph::with_text(text, CharProps::default());
            paragraph.props.outline_level = Some(level);
            para_block(paragraph)
        };
        let mut doc = Document::new();
        doc.body = vec![para("Parent heading", 1), para("Child heading", 2), para("Leaf heading", 1)];
        doc
    }

    fn nav_harness(app: WordApp) -> egui_kittest::Harness<'static, WordApp> {
        let install = std::rc::Rc::new(std::cell::Cell::new(false));
        let mut h = crate::test_harness::builder().with_size(egui::vec2(400.0, 400.0)).build_ui_state(
            move |ui, app: &mut WordApp| {
                if !install.get() {
                    crate::app::fonts::install_ui_fonts(ui.ctx(), crate::i18n::Lang::EN);
                    install.set(true);
                    return;
                }
                super::nav(app, ui);
            },
            app,
        );
        h.run_steps(4);
        h
    }

    #[test]
    fn move_before_uses_only_visible_rows() {
        let items: Vec<(Path, u8, String)> = (0..4).map(|i| (Path::top(i), if i == 1 { 2 } else { 1 }, format!("H{i}"))).collect();
        // A is collapsed, so A.1 (index 1) is hidden. The list reports `to` in shown-row order.
        let shown = [0usize, 2, 3];
        let moved = ReorderMove::new(3usize, vec![3usize], 1, false);
        assert_eq!(move_before(&shown, &items, &moved), json!(items[2].0.0), "the drop must land before B, not inside collapsed A");
    }

    /// #nav-bug-2: a top-level leaf keeps the disclosure column, so it lines up with a
    /// top-level group that has a triangle before it.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn top_level_headings_align_when_only_some_have_children() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);
        let parent = h.get_by_label("Parent heading").rect();
        let child = h.get_by_label("Child heading").rect();
        let leaf = h.get_by_label("Leaf heading").rect();
        let disclosure = h.get_by_role_and_label(egui::accesskit::Role::Button, "Collapse Parent heading").rect();

        // The tree nodes' accessibility rects span the whole row, so read the drawn text's first
        // dark pixel instead: the leaf's label must start where the group's label does, past the
        // disclosure column, while the child stays indented further.
        let img = h.render().expect("the navigation pane renders");
        let first_ink = |row: egui::Rect, from: f32| -> u32 {
            use std::collections::HashMap;
            let y0 = (row.top() + 3.0).round() as u32;
            let y1 = (row.bottom() - 3.0).round() as u32;
            let x0 = row.left().round() as u32;
            let x1 = row.right().round() as u32;
            let mut counts: HashMap<[u8; 4], usize> = HashMap::new();
            for x in x0..x1 {
                for y in y0..y1 {
                    *counts.entry(img.get_pixel(x, y).0).or_default() += 1;
                }
            }
            let bg = counts.iter().max_by_key(|(_, n)| *n).map(|(c, _)| *c).expect("row has pixels");
            for x in (from.round() as u32)..x1 {
                for y in y0..y1 {
                    let p = img.get_pixel(x, y).0;
                    let delta = u32::from(p[0].abs_diff(bg[0])) + u32::from(p[1].abs_diff(bg[1])) + u32::from(p[2].abs_diff(bg[2]));
                    if p[3] > 0 && delta > 6 {
                        return x;
                    }
                }
            }
            panic!("no text ink in {row:?} from x={from}, background {bg:?}");
        };
        let parent_ink = first_ink(parent, disclosure.right() - 2.0);
        let leaf_ink = first_ink(leaf, leaf.left());
        let child_ink = first_ink(child, child.left());
        assert!(
            parent_ink.abs_diff(leaf_ink) <= 3,
            "Parent's label starts at {parent_ink}, leaf's at {leaf_ink}: top-level leaves must keep the disclosure column"
        );
        assert!(child_ink > leaf_ink + 3, "the child stays indented under Parent");
    }

    /// The first outline level need not be 0: custom heading styles often resolve to level 1.
    /// The first tree level must still reserve the disclosure column for its leaves.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn top_level_headings_align_when_the_first_outline_level_is_one() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(shifted_outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);
        let parent = h.get_by_label("Parent heading").rect();
        let child = h.get_by_label("Child heading").rect();
        let leaf = h.get_by_label("Leaf heading").rect();
        let disclosure = h.get_by_role_and_label(egui::accesskit::Role::Button, "Collapse Parent heading").rect();
        let img = h.render().expect("the navigation pane renders");
        let first_ink = |row: egui::Rect, from: f32| -> u32 {
            use std::collections::HashMap;
            let y0 = (row.top() + 3.0).round() as u32;
            let y1 = (row.bottom() - 3.0).round() as u32;
            let x0 = row.left().round() as u32;
            let x1 = row.right().round() as u32;
            let mut counts: HashMap<[u8; 4], usize> = HashMap::new();
            for x in x0..x1 {
                for y in y0..y1 {
                    *counts.entry(img.get_pixel(x, y).0).or_default() += 1;
                }
            }
            let bg = counts.iter().max_by_key(|(_, n)| *n).map(|(c, _)| *c).expect("row has pixels");
            for x in (from.round() as u32)..x1 {
                for y in y0..y1 {
                    let p = img.get_pixel(x, y).0;
                    let delta = u32::from(p[0].abs_diff(bg[0])) + u32::from(p[1].abs_diff(bg[1])) + u32::from(p[2].abs_diff(bg[2]));
                    if p[3] > 0 && delta > 6 {
                        return x;
                    }
                }
            }
            panic!("no text ink in {row:?} from x={from}, background {bg:?}");
        };
        let parent_ink = first_ink(parent, disclosure.right() - 2.0);
        let leaf_ink = first_ink(leaf, leaf.left());
        let child_ink = first_ink(child, child.left());
        assert!(
            parent_ink.abs_diff(leaf_ink) <= 3,
            "Parent starts at {parent_ink}, leaf at {leaf_ink}: level-1 leaves must keep the disclosure column"
        );
        assert!(child_ink > leaf_ink + 3, "the child stays indented under Parent");
    }

    /// #nav-bug-1: the row menu hangs from the request's point, not the whole navigation list,
    /// so a left click beside the menu closes it; its rows still take a left click.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn nav_context_menu_closes_on_a_left_click_outside() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);

        let clicked_at = h.get_by_label("Parent heading").rect().center();
        h.get_by_label("Parent heading").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "right-clicking a heading opens its menu");
        let menu_rect = h.get_by_role(egui::accesskit::Role::Menu).rect();
        assert!(
            menu_rect.left_top().distance(clicked_at) < 24.0,
            "nav menu must open at the clicked point: menu {:?}, click {:?}",
            menu_rect,
            clicked_at
        );

        h.get_by_label("Select Section").click();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_none(), "choosing a row closes the menu");
        assert!(h.state().session.selected_text().contains("Parent heading"), "the menu row still runs nav.select");

        h.get_by_label("Parent heading").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "the menu reopens");
        let outside = h.get_by_label("Parent heading").rect().center() - egui::vec2(20.0, 20.0);
        h.event(egui::Event::PointerMoved(outside));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.run_steps(1);
        }
        h.run_steps(2);
        assert!(h.query_by_label("Select Section").is_none(), "a left click outside the menu closes it");
    }

    /// A coalesced primary press and release used to be mistaken for a click on a menu row and
    /// left the navigation menu up. The release point outside the menu must close it.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn coalesced_left_click_outside_nav_menu_closes_it() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);
        let at = h.get_by_label("Parent heading").rect().center();
        h.get_by_label("Parent heading").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "right-clicking opens the menu");

        let outside = at - egui::vec2(20.0, 20.0);
        h.event(egui::Event::PointerMoved(outside));
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        }
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_none(), "a coalesced left click outside closes the nav menu");
    }

    /// A second right click must move the navigation menu to the new row even while the first
    /// menu is still open. The event can be swallowed by the overlay, so the row's raw secondary
    /// release is the reliable source of the new point.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_second_right_click_moves_the_open_nav_menu() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);

        let first = h.get_by_label("Parent heading").rect().center();
        h.get_by_label("Parent heading").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "the first right click opens the menu");
        let first_rect = h.get_by_role(egui::accesskit::Role::Menu).rect();
        assert!(first_rect.left_top().distance(first) < 24.0, "first menu at {first_rect:?}, click {first:?}");

        // The first menu covers the rows below it, so use the left edge of the same row: that
        // point is inside the row but outside the open menu.
        let second = h.get_by_label("Parent heading").rect().left_center() + egui::vec2(8.0, 0.0);
        h.event(egui::Event::PointerMoved(second));
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: second, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            h.run_steps(1);
        }
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "the menu stays open for the second row");
        let second_rect = h.get_by_role(egui::accesskit::Role::Menu).rect();
        assert!(
            second_rect.left_top().distance(second) < 24.0,
            "a second right click must move the nav menu: menu {:?}, click {:?}, first {:?}",
            second_rect,
            second,
            first
        );
    }

    /// The canvas pass runs even when the canvas menu is closed; it must not erase a navigation
    /// press held across frames. Without this, a second right click whose press and release land in
    /// different frames cannot move an open Section menu (local CodeRabbit unverified concern).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_cross_frame_nav_right_click_survives_the_canvas_pass() {
        use egui_kittest::kittest::Queryable;
        use std::cell::Cell;
        use std::rc::Rc;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let install = Rc::new(Cell::new(false));
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            move |ui, app: &mut WordApp| {
                if !install.get() {
                    crate::app::fonts::install_ui_fonts(ui.ctx(), crate::i18n::Lang::EN);
                    install.set(true);
                    return;
                }
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                crate::canvas::track_secondary_press(app, &ctx);
                super::nav(app, ui);
                crate::canvas::show(app, ui);
            },
            app,
        );

        h.get_by_label("Parent heading").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "the first right click opens the Section menu");
        let first = h.get_by_role(egui::accesskit::Role::Menu).rect();

        // Use the row's left edge: the open menu covers the middle of the rows below it.
        let second = h.get_by_label("Leaf heading").rect().left_center() + egui::vec2(8.0, 0.0);
        h.event(egui::Event::PointerMoved(second));
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: second, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
        h.run_steps(1);
        assert!(h.state().canvas.secondary_press_origin.is_some(), "the canvas pass must keep a press held for the navigation menu");
        h.event(egui::Event::PointerButton { pos: second, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
        h.run_steps(3);

        assert!(h.query_by_label("Select Section").is_some(), "the Section menu stays open");
        let moved = h.get_by_role(egui::accesskit::Role::Menu).rect();
        assert!(
            moved.left_top().distance(second) < 24.0 && moved.left_top().distance(first.left_top()) > 8.0,
            "a cross-frame right click moves the menu: {first:?} -> {moved:?}, click {second:?}"
        );
    }

    /// With no Section menu open, dragging Secondary from the search field onto a heading must not
    /// open that heading's menu. The fallback is only for retargeting an existing menu, and it
    /// requires a paired click that starts and ends on the same row (#10132 review finding 4907628739).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_unrelated_secondary_drag_does_not_open_a_heading_menu() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);
        let search = h.get_by_label("Search document").rect().center();
        let heading = h.get_by_label("Parent heading").rect().center();
        assert!(h.query_by_label("Select Section").is_none(), "no Section menu is open yet");

        h.event(egui::Event::PointerMoved(search));
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: search, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
        h.event(egui::Event::PointerButton { pos: heading, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
        h.run_steps(3);

        assert!(h.query_by_label("Select Section").is_none(), "a drag from outside the heading list must not open a Section menu");
    }

    /// A menu opened on one outline must not survive an edit that renumbers or removes headings:
    /// its saved row/path would otherwise resolve against a different section (#10132 review).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_outline_edit_while_a_section_menu_is_open_dismisses_it() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);
        h.get_by_label("Leaf heading").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "right-clicking opens the menu");

        // Edit the existing document in place so only the outline changes. Replacing the Session
        // also changes document_id, which the sibling test covers, and would hide a regression
        // where the outline hash guard is removed (#10132 re-review).
        let id_before = h.state().session.document_id();
        h.state_mut().session.doc.body.remove(0);
        h.state_mut().session.relayout();
        assert_eq!(h.state().session.document_id(), id_before, "an in-place edit keeps the document id");
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_none(), "an outline change dismisses the stale section menu");
    }

    /// A whole-section move shifts the paths of the headings it passes. Collapse state is stored
    /// by path, so it must be re-keyed to the same heading after a successful move (#10132
    /// re-review). The body is reordered directly here: the engine's `nav.move` lives on the
    /// core branch, not this UI-only one, so the test drives the remap against the resulting
    /// document rather than through an unregistered command.
    #[test]
    fn collapse_state_follows_its_heading_after_a_move() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_collapsed.insert(Path::top(0));
        let collapsed = collapsed_block_ptrs(&app);
        // Move the Leaf section before Parent (take it out and insert at the front), shifting
        // Parent from [0] to [1] and Child from [1] to [2]. The Arc blocks survive the reorder.
        let leaf = app.session.doc.body.remove(2);
        app.session.doc.body.insert(0, leaf);
        remap_collapsed_after_edit(&mut app, &collapsed);
        let after = nav_headings(&app.session.doc);
        let parent = after.iter().find(|(_, _, text)| text == "Parent heading").expect("the parent survived");
        assert_eq!(parent.0, Path::top(1), "Parent moved down one paragraph");
        assert!(app.ui.nav_collapsed.contains(&parent.0), "collapse state follows Parent to its new path");
        assert!(!app.ui.nav_collapsed.contains(&Path::top(0)), "the old path no longer means Parent");
        assert!(!app.ui.nav_collapsed.contains(&Path::top(2)), "Leaf did not inherit Parent's collapse");
    }

    /// Two equal-labelled headings swap places. A text+occurrence identity cannot tell which one
    /// the reader collapsed and would move the state to the other; the block pointer keeps it on
    /// the original heading (#10132 re-review).
    #[test]
    fn collapse_follows_the_original_of_two_equal_headings() {
        let para = |text: &str, style: &str| para_block(Paragraph::with_text(text, CharProps::default()).styled(style));
        let mut doc = Document::new();
        doc.body = vec![para("Same", "Heading1"), para("A child", "Heading2"), para("Same", "Heading1"), para("B child", "Heading2")];
        let mut app = WordApp::new(wordcraft_engine::Session::new(doc), crate::Services::default());
        app.ui.nav_collapsed.insert(Path::top(0));
        let collapsed = collapsed_block_ptrs(&app);
        app.session.doc.body.swap(0, 2);
        remap_collapsed_after_edit(&mut app, &collapsed);
        assert!(app.ui.nav_collapsed.contains(&Path::top(2)), "collapse follows the original block, now at [2]");
        assert!(!app.ui.nav_collapsed.contains(&Path::top(0)), "the equal-labelled heading that slid in did not inherit it");
    }

    /// Two collapsed headings swap positions. Removing every old path before inserting any new
    /// one keeps both records: inserting one heading's new path first would otherwise be erased
    /// when the other's old path (the same path) is removed (#10132 re-review).
    #[test]
    fn collapse_survives_two_headings_swapping_paths() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_collapsed.insert(Path::top(0));
        app.ui.nav_collapsed.insert(Path::top(2));
        let collapsed = collapsed_block_ptrs(&app);
        // Swap Parent [0] and Leaf [2]; Child [1] stays.
        let parent = app.session.doc.body.remove(0);
        let leaf = app.session.doc.body.remove(1);
        app.session.doc.body.insert(0, leaf);
        app.session.doc.body.insert(2, parent);
        remap_collapsed_after_edit(&mut app, &collapsed);
        assert_eq!(app.ui.nav_collapsed.len(), 2, "both collapse records survive the swap");
        assert!(app.ui.nav_collapsed.contains(&Path::top(0)), "the block that was at [2] keeps its collapse at [0]");
        assert!(app.ui.nav_collapsed.contains(&Path::top(2)), "the block that was at [0] keeps its collapse at [2]");
    }

    /// EtSy9 (#10132 re-review): nested headings A/Achild/B/Bchild share one table cell. A
    /// mutating dispatch keeps the old document alive, so `container_mut` clones that table
    /// through `Arc::make_mut`. The containing table block changes identity even though A
    /// survives; a container-pointer key then loses A's collapse when an unrelated B is
    /// deleted. Keying A's own paragraph block resolves its full path after the clone.
    #[test]
    fn collapse_survives_a_nested_table_clone_after_deleting_another_section() {
        let para = |text: &str, style: &str| para_block(Paragraph::with_text(text, CharProps::default()).styled(style));
        let mut doc = Document::new();
        let mut table = wordcraft_doc::table::Table::new(1, 1, 200.0);
        table.rows[0].cells[0].blocks = vec![
            para("A", "Heading1"),
            para("A child", "Heading2"),
            para("B", "Heading1"),
            para("B child", "Heading2"),
        ];
        doc.body = vec![std::sync::Arc::new(wordcraft_doc::Block::Table(table))];
        let mut app = WordApp::new(wordcraft_engine::Session::new(doc), crate::Services::default());

        let items = nav_headings(&app.session.doc);
        let a = items.iter().find(|(_, _, t)| t == "A").map(|(p, _, _)| p.clone()).expect("A is a heading");
        let b = items.iter().find(|(_, _, t)| t == "B").map(|(p, _, _)| p.clone()).expect("B is a heading");
        assert_eq!(a.depth(), 1, "A is nested inside the table cell");
        app.ui.nav_collapsed.insert(a.clone());
        let captured = collapsed_block_ptrs(&app);
        let a_ptr = captured.iter().find(|(p, _)| p == &a).map(|(_, ptr)| *ptr).expect("A's own block was captured");

        // The pre-edit document still holds the table Arc, so container_mut must clone it.
        let old_table = app.session.doc.body[0].clone();
        {
            let table = app.session.doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table.rows[0].cells[0].blocks.remove(3); // B child
            table.rows[0].cells[0].blocks.remove(2); // B
        }
        assert_ne!(
            std::sync::Arc::as_ptr(&old_table),
            std::sync::Arc::as_ptr(&app.session.doc.body[0]),
            "the shared table was cloned by the mutating dispatch",
        );
        assert_eq!(block_paths(&app.session.doc).get(&a_ptr), Some(&a), "A's paragraph block survives the table clone");

        remap_collapsed_after_edit(&mut app, &captured);
        assert!(app.ui.nav_collapsed.contains(&a), "A stays collapsed after an unrelated B is deleted");
        assert!(!app.ui.nav_collapsed.contains(&b), "the deleted B does not keep a stale collapse");
    }

    /// The old nested suffix cannot follow an in-cell reorder (#10132 re-review, EtSy9):
    /// resolving the heading's own block against the new full path keeps A's collapse on A
    /// even after paragraphs inside its cell change position.
    #[test]
    fn collapse_follows_a_nested_heading_after_an_in_cell_reorder() {
        let para = |text: &str, style: &str| para_block(Paragraph::with_text(text, CharProps::default()).styled(style));
        let mut doc = Document::new();
        let mut table = wordcraft_doc::table::Table::new(1, 1, 200.0);
        table.rows[0].cells[0].blocks = vec![
            para("A", "Heading1"),
            para("A child", "Heading2"),
            para("B", "Heading1"),
            para("B child", "Heading2"),
        ];
        doc.body = vec![std::sync::Arc::new(wordcraft_doc::Block::Table(table))];
        let mut app = WordApp::new(wordcraft_engine::Session::new(doc), crate::Services::default());

        let a_before = nav_headings(&app.session.doc).into_iter().find(|(_, _, t)| t == "A").map(|(p, _, _)| p).expect("A");
        app.ui.nav_collapsed.insert(a_before.clone());
        let captured = collapsed_block_ptrs(&app);

        let old_table = app.session.doc.body[0].clone();
        {
            let table = app.session.doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table.rows[0].cells[0].blocks.rotate_left(2);
        }
        assert_ne!(
            std::sync::Arc::as_ptr(&old_table),
            std::sync::Arc::as_ptr(&app.session.doc.body[0]),
            "the in-cell reorder cloned the shared table",
        );
        let a_after = nav_headings(&app.session.doc).into_iter().find(|(_, _, t)| t == "A").map(|(p, _, _)| p).expect("A survived");
        assert_ne!(a_after, a_before, "A has a new full path after the in-cell reorder");

        remap_collapsed_after_edit(&mut app, &captured);
        assert!(app.ui.nav_collapsed.contains(&a_after), "collapse follows A to its new nested path");
        assert!(!app.ui.nav_collapsed.contains(&a_before), "the old nested suffix no longer points at A");
    }

    /// Equal headings keep the same outline tuple when a command swaps them. The document
    /// revision must still change so a stored Section menu is invalidated rather than acting on
    /// the heading that moved into its old path (#10132 re-review). `section_menu_key` is the
    /// validation key the menu stores; it must reflect a revision bump even when the tuples don't
    /// change.
    #[test]
    fn a_section_reorder_changes_the_menu_validation_revision() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        let items = nav_headings(&app.session.doc);
        let key_before = section_menu_key(&app, &items);
        // A reorder can leave the heading tuples byte-for-byte equal. The revision bump is the
        // only witness, so the key must move with it.
        app.session.touch();
        assert_eq!(nav_headings(&app.session.doc), items, "the outline tuples are unchanged");
        let key_after = section_menu_key(&app, &items);
        assert_ne!(key_after, key_before, "the outline-key revision witnesses the reorder");
    }

    /// Two documents with identical outlines must not share an open Section menu: the stored path
    /// would pass the outline hash check after a `sync_document` and act on the new document
    /// (#10132 review, Section menu identity).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_document_switch_while_a_section_menu_is_open_dismisses_it() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.ui.nav_tab = "headings".into();
        let mut h = nav_harness(app);
        h.get_by_label("Leaf heading").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_some(), "right-clicking opens the menu");

        let old_id = h.state().session.document_id();
        // Same outline, new document id: only the document identity can tell them apart.
        h.state_mut().session = wordcraft_engine::Session::new(outline_doc());
        assert_ne!(h.state().session.document_id(), old_id, "a replacement gets a fresh document id");
        // Go through the same path New/Open use, not just the Session swap: `sync_document`
        // must invalidate the menu before the replacement document is drawn (#10132 re-review).
        h.state_mut().sync_document();
        h.run_steps(3);
        assert!(h.query_by_label("Select Section").is_none(), "a document switch dismisses the stale section menu");
    }

    /// The app releases stale menus outside `nav`'s own frame; it must use the same typed key as
    /// the pane, or egui's type-keyed temp store silently misses the state (#10132 review).
    #[test]
    fn the_app_fallback_clears_section_menu_state_by_its_shared_type() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("nav_row_menu");
        ctx.data_mut(|d| d.insert_temp(id, (Path::top(0), Pos2::new(1.0, 2.0), true, 7u64)));
        assert!(clear_section_menu_state(&ctx, id), "the shared helper finds the stored state");
        assert!(!clear_section_menu_state(&ctx, id), "and removes it");
        ctx.data(|d| assert!(d.get_temp::<SectionMenuState>(id).is_none()));
    }

    /// The nav fallback uses the same gesture boundary as the canvas: a focus loss drops the
    /// pre-focus press, while a press after focus returns can still pair with its release
    /// (#10132 local review).
    #[test]
    fn a_nav_release_does_not_pair_across_focus_loss() {
        let ctx = egui::Context::default();
        let a = egui::pos2(200.0, 200.0);
        let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
        ctx.input_mut(|i| i.events = vec![btn(a, true), egui::Event::WindowFocused(false), egui::Event::WindowFocused(true), btn(a, false)]);
        assert!(super::secondary_press_before(&ctx, 3).is_none(), "focus loss breaks the nav press/release pair");
    }

    #[test]
    fn a_nav_press_after_focus_return_is_still_paired() {
        let ctx = egui::Context::default();
        let a = egui::pos2(200.0, 200.0);
        let b = egui::pos2(500.0, 500.0);
        let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
        ctx.input_mut(|i| {
            i.events = vec![btn(a, true), egui::Event::WindowFocused(false), egui::Event::WindowFocused(true), btn(b, true), btn(b, false)]
        });
        assert_eq!(super::secondary_press_before(&ctx, 4), Some((3, b)), "the nav fallback pairs the later press with its own release");
    }

    /// The stored press is also unusable after focus loss: an old heading origin must not be
    /// borrowed to retarget the Section menu when a cancelled gesture releases elsewhere
    /// (#10132 local review).
    #[test]
    fn a_nav_held_press_is_not_borrowed_across_focus_loss() {
        let ctx = egui::Context::default();
        let a = egui::pos2(200.0, 200.0);
        let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
        let mut app = WordApp::new(wordcraft_engine::Session::new(outline_doc()), crate::Services::default());
        app.canvas.secondary_press_release_base = Some((a, 0.0));
        app.canvas.secondary_press_release_pending = true;
        ctx.input_mut(|i| i.events = vec![egui::Event::WindowFocused(false), egui::Event::WindowFocused(true), btn(a, false)]);
        assert!(super::held_secondary_press(&app, &ctx, 2).is_none(), "focus loss invalidates the stored base");
        ctx.input_mut(|i| i.events = vec![btn(a, false)]);
        assert_eq!(super::held_secondary_press(&app, &ctx, 0), Some(a), "an uninterrupted release may still borrow it");
    }
}
