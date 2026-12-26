//! The ribbon: tab strip and every tab's groups. Each control runs a command by id.

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::menu::ribbon::RibbonLook;
use craft::menu::{Ribbon, RibbonOutput, RibbonRow, RibbonTab};
use craft::theme::Variant;
use craft::ui::contract::{Bind, Entry};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::tabs::StripEnd;
use egui::Ui;
use serde_json::json;

use crate::WordApp;

mod arrange;
mod charts;
pub(crate) mod common;
mod context_menu;
mod design;
mod draw;
mod galleries;
mod home;
pub(crate) mod insert;
mod language;
mod layout;
mod mailings;
mod picture;
mod references;
mod review;
mod shape;
mod table;
mod tabs;
mod underline;
mod view;

pub(crate) use arrange::wrap_text_items;
use charts::{chart_design, smart_art_design};
use common::custom_groups;
pub(crate) use common::weight_menu;
pub(crate) use context_menu::command_menu;
use design::design;
use draw::draw;
use home::home;
use insert::insert;
#[cfg(test)]
pub(crate) use language::PROOFING_LANGUAGES;
#[cfg(test)]
pub(crate) use language::all_languages;
#[cfg(test)]
pub(crate) use language::short_languages;
pub(crate) use language::sort_key;
pub(crate) use language::{
    caret_language, caret_language_proofed, caret_missing_dictionary, caret_no_proof, caret_unreadable_dictionary, language_menu,
};
pub(crate) use language::{display_name, language_list, language_name, same_language, tag_for_pack};
use layout::layout;
use mailings::mailings;
use picture::picture_format;
use references::{references, zotero};
use review::{developer, help, review};
use shape::shape_format;
use table::{table_design, table_layout};
use tabs::reading_toolbar;
pub use tabs::{
    TABS, contextual_tabs, has_chart_selected, has_picture_selected, has_shape_selected, has_smart_art_selected, in_table_public, resolve_tab,
};
use view::{outlining, view};

/// What a pass with no ribbon reports.
pub(crate) fn no_ribbon() -> RibbonOutput<String> {
    // PLAN: assumed `RibbonOutput::tab_ids` (S-L361) has a `Default` value; the field replaces `menu`.
    RibbonOutput { shown: None, picked: None, controls: None, tabs: None, tab_ids: Default::default(), row: None }
}

/// How the ribbon buttons look, in points: large icons 36 points square, so a large button (its
/// icon over two label lines) is as tall as the three small rows beside it and leaves no more room
/// under a one-line label than the old ribbon's 32-point icons did over its shorter rows; the rest
/// 17, as the old ribbon drew them; menu arrows as filled triangles in 10 points; small rows 24
/// points high, the least target size the accessibility standard asks for (and the old ribbon's
/// 24-point-wide icon buttons), a tight gap apart; tabs in the text colour over a 3-point
/// underline; the body on its own lighter fill, ruled above and below.
pub(crate) const RIBBON_LOOK: RibbonLook = RibbonLook::new(36, 17).arrow(10).row(24).tabs(3).body(craft::menu::ribbon::RibbonBody::Band);

/// Draws the Read toolbar or the full ribbon, switching to and from the contextual Equation and
/// Outlining tabs and showing the available tab strip. The output carries the record of the ribbon's
/// controls for the keytips.
pub fn show(app: &mut WordApp, ui: &mut Ui) -> RibbonOutput<String> {
    // #6996's shown-tab press is judged against the frame's start state: a frame runs more than one
    // pass, and the press has already switched the tab by the second.
    {
        let ctx = ui.ctx().clone();
        let frame = ctx.cumulative_frame_nr();
        let id = ui.scope_id().with("ribbon-frame-start");
        ctx.data_mut(|d| {
            let entry = d.get_temp_mut_or::<(u64, String, bool)>(id, (frame, app.ui.tab.clone(), app.ui.ribbon_collapsed));
            if entry.0 != frame {
                *entry = (frame, app.ui.tab.clone(), app.ui.ribbon_collapsed);
            }
        });
    }
    if app.session.view.read_mode {
        if !ui.is_sizing_pass() {
            app.chrome.ribbon_context_menu = false;
        }
        reading_toolbar(app, ui);
        return no_ribbon();
    }
    let _anchor_reads = app.session.reuse_text_box_anchors();
    // Editing an equation brings up the Equation tab; leaving it goes back.
    if app.session.math.is_some() {
        if app.equation_prev_tab.is_none() {
            app.equation_prev_tab = Some(app.ui.tab.clone());
            app.ui.tab = "Equation".into();
        }
    } else if let Some(prev) = app.equation_prev_tab.take()
        && app.ui.tab == "Equation"
    {
        app.ui.tab = prev;
    }
    // Outline view brings up the Outlining tab; closing it goes back.
    if app.session.view.mode == wordcraft_layout::ViewMode::Outline {
        if app.outline_prev_tab.is_none() {
            app.outline_prev_tab = Some(app.ui.tab.clone());
            app.ui.tab = "Outlining".into();
        }
    } else if let Some(prev) = app.outline_prev_tab.take()
        && app.ui.tab == "Outlining"
    {
        app.ui.tab = prev;
    }
    // The tabs shown: File, the user's tabs in their order (Customize Ribbon, #379), then the
    // contextual ones (the Outlining tab right after File). A contextual tab (Table, Picture
    // Format) may be stored while the selection moved away, and a tab may have been hidden.
    let user_tabs = app.session.ribbon.tabs().into_owned();
    let mut names: Vec<(String, bool)> = vec![("File".to_string(), false)];
    names.extend(user_tabs.iter().filter(|e| !e.hidden).map(|e| (e.name.clone(), e.custom)));
    for ct in contextual_tabs(&app.session) {
        if ct == "Outlining" {
            names.insert(1.min(names.len()), (ct.to_string(), false));
        } else if !names.iter().any(|(n, _)| n == ct) {
            names.push((ct.to_string(), false));
        }
    }
    {
        let listed: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
        let next = resolve_tab(&app.ui.tab, &listed);
        let next = if listed.contains(&next) { next } else { listed.iter().copied().find(|n| *n != "File").unwrap_or(next) };
        if next != app.ui.tab {
            app.ui.tab = next.to_string();
        }
    }
    let tabs: Vec<RibbonTab<String>> = names
        .iter()
        .map(|(name, custom)| {
            // A custom tab's name is the user's own text: shown as typed.
            let label = if *custom { name.clone() } else { tl!(name.as_str()).to_string() };
            let tab = RibbonTab::new(name.clone(), label);
            let contextual = wordcraft_engine::ribbon::CONTEXTUAL_TABS.contains(&name.as_str()) && !user_tabs.iter().any(|e| e.name == *name);
            if contextual { tab.contextual() } else { tab }
        })
        .collect();

    let track = app.session.doc.settings.track_changes;
    let editing_label = if track { tl!("Reviewing") } else { tl!("Editing") };
    let modes = [
        Entry::new(CommandRef::with_params("review.trackChanges", json!({"value": false})), tl!("Editing — edit the document directly").to_string())
            .checked(!track),
        Entry::new(CommandRef::with_params("review.trackChanges", json!({"value": true})), tl!("Reviewing — edits become suggestions").to_string())
            .checked(track),
    ];
    let ends = [
        // The strip lays these out start to end, so Share, the old strip's outermost button, comes last. Comments and
        // Editing are plain (ghost) buttons, as in v0.18.1; Share is a filled accent button.
        StripEnd::command(tl!("Comments").to_string(), IconSpec::svg(IconId::new("comment")), CommandRef::new("view.commentsPane")),
        StripEnd::menu(editing_label.to_string(), IconSpec::svg(IconId::new("wordcraft.pencil")), &modes),
        StripEnd::command(
            tl!("Share").to_string(),
            IconSpec::svg(IconId::new("share")),
            CommandRef::with_params("ui.backstage", json!({"value": true, "page": "export"})),
        )
        .variant(Variant::PRIMARY),
    ];
    // The context menu's body captures these, never `app`, which the row body borrows.
    let qat: Vec<String> = app.session.ribbon.qat().into_iter().map(str::to_string).collect();
    let qat_shown = app.ui.quick_access_toolbar;
    // The collapse state is written through `ui.collapseRibbon`, the one write path, when the strip toggles it.
    let mut collapsed = app.ui.ribbon_collapsed;
    let context_open = std::cell::Cell::new(false);
    let out = Ribbon::new(tl!("Ribbon").to_string(), &tabs, Bind::given(app.ui.tab.clone()))
        .trailing(&ends)
        .minimised(Bind::bound(&mut collapsed))
        .context_menu(&mut |ui, request, _| {
            context_open.set(true);
            context_menu::rows(ui, request, &qat, qat_shown);
        })
        // Large icons 36 points square and every other icon 17 (`RIBBON_LOOK`), and the dialog
        // launcher as a small corner arrow, as the old ribbon drew it.
        .look(RIBBON_LOOK)
        .launcher_icon(IconId::new("launcher"))
        .show(ui, |row, key| {
            let entry = user_tabs.iter().find(|e| e.name == *key);
            match entry {
                // Every tab hidden: nothing to show.
                Some(e) if e.hidden => return,
                Some(e) if e.custom => return custom_groups(row, app, &e.groups),
                _ => {}
            }
            tab_body(row, app, key.as_str());
            if let Some(e) = entry {
                custom_groups(row, app, &e.groups);
            }
        });
    if !ui.is_sizing_pass() {
        app.chrome.ribbon_context_menu = context_open.get();
    }
    // The framework toggled the minimised state itself this pass (a double click on a tab).
    let framework_toggled = collapsed != app.ui.ribbon_collapsed;
    if framework_toggled {
        let _ = app.run("ui.collapseRibbon", json!({}));
    }
    // As in Office (#6996): a press on the tab shown hides the ribbon, and a press on any tab but File
    // brings it back. The framework reports the tab a press picks as `shown` — also when nothing was
    // pressed — so the pressed tab is told apart by hit-testing the strip's recorded tab rects. The
    // tab and the collapsed state are snapshotted at the start of the frame (a frame runs more than
    // one pass, and the press has already switched the tab by the second), and the target state is
    // applied idempotently; when the framework's own minimise toggle fired this pass (a double
    // click), this branch stays out of it.
    // Only a press that reaches the ribbon's own layer counts: not one on a menu or dialog over a tab, or beside a
    // modal dialog.
    let press = ui
        .input(|i| i.pointer.primary_pressed().then(|| i.pointer.interact_pos()).flatten())
        .filter(|pos| ui.ctx().layer_id_at(*pos) == Some(ui.layer_id()));
    if let (Some(pos), Some(controls)) = (press, out.controls.as_ref()) {
        let ctx = ui.ctx().clone();
        let layer = ui.layer_id();
        let pressed = out
            .tab_ids
            .iter()
            .find(|(_, node)| {
                controls
                    .elements
                    .iter()
                    .enumerate()
                    .any(|(i, el)| el.node() == *node && controls.rect_in(&ctx, i, layer).is_some_and(|rect| rect.contains(pos)))
            })
            .map(|(tab, _)| tab.clone());
        if let Some(tab) = pressed
            && tab != "File"
            && !app.session.view.focus_mode
            && !framework_toggled
        {
            let frame = ctx.cumulative_frame_nr();
            let id = ui.scope_id().with("ribbon-frame-start");
            let (pre_tab, pre_collapsed) = ctx.data_mut(|d| {
                d.get_temp::<(u64, String, bool)>(id)
                    .filter(|e| e.0 == frame)
                    .map_or((app.ui.tab.clone(), app.ui.ribbon_collapsed), |e| (e.1.clone(), e.2))
            });
            let target = if tab == pre_tab {
                Some(!pre_collapsed)
            } else if pre_collapsed {
                Some(false)
            } else {
                None
            };
            if let Some(target) = target
                && app.ui.ribbon_collapsed != target
            {
                let _ = app.run("ui.collapseRibbon", json!({}));
            }
        }
    }
    // A pick from the overflow menu has no tab rect to press: it also brings the ribbon back, on the
    // press's terms (not File, not in Focus, where the ribbon is dropped over the page).
    if out.picked.as_deref().is_some_and(|tab| tab != "File") && !app.session.view.focus_mode && !framework_toggled && app.ui.ribbon_collapsed {
        let _ = app.run("ui.collapseRibbon", json!({}));
    }
    // Only the pointer tells a click from the other ways to choose a tab: the framework takes the keys it acts on out of
    // the pass's events.
    let clicked = ui.ctx().input(|i| i.pointer.any_pressed() || i.pointer.any_released());
    // A click on a tab is reported as `shown`, a pick from the overflow menu as `picked`.
    if let Some(tab) = out.picked.clone().or_else(|| out.shown.clone())
        && tab != app.ui.tab
    {
        let _ = app.run("ui.tab", json!({"tab": tab}));
        // A click on a tab name keeps typing in the document (#1093): the press moves focus off the page when the pass
        // ends, so the page takes the keyboard back after it. A tab reached with the keys or pressed by a screen reader
        // keeps it, and File's page has its own focus.
        if clicked && !app.ui.backstage {
            app.canvas.focus_page_after_pass();
        }
    }
    // The overflow menu gives the focus back to what had it before the menu opened: the page, when a screen reader opened
    // the menu from there. After a pick that was no click the tab has it: the strip takes the focus, and its lead goes to
    // the tab shown.
    if out.picked.is_some() && !clicked && !app.ui.backstage {
        let mut elements = out.controls.iter().flat_map(|controls| &controls.elements);
        if let Some(tab) = elements.find(|e| out.tab_ids.iter().any(|(_, node)| e.node() == *node)) {
            // A tab's element is a part of the strip and has the strip's id.
            focus::request(ui.ctx(), FocusTarget::Id(tab.id));
        }
    }
    out
}

/// The groups of the built-in tab `tab`.
// PLAN: the tab functions (`home`, `insert`, ..., `equation_tab::show`, `custom_groups`) still take `(app, ui)` at the
// base; their owners (ribbon-w9, w15-w19) port them to `(row, app)`, which is what is called here. `RibbonRow` has no
// `Ui` accessor, so an `(app, ui)` call cannot be made from the row. `mod galleries;` is ribbon-w12's file and
// `widgets/font_box.rs` is ribbon-w11's.
fn tab_body(row: &mut RibbonRow<'_>, app: &mut WordApp, tab: &str) {
    match tab {
        "Home" => home(row, app),
        "Insert" => insert(row, app),
        "Draw" => draw(row, app),
        "Design" => design(row, app),
        "Layout" => layout(row, app),
        "References" => references(row, app),
        "Mailings" => mailings(row, app),
        "Review" => review(row, app),
        "View" => view(row, app),
        "Developer" => developer(row, app),
        "Citations" => zotero(row, app),
        "Help" => help(row, app),
        "Table Design" => table_design(row, app),
        "Table Layout" => table_layout(row, app),
        "Equation" if app.session.math.is_some() => crate::equation_tab::show(row, app),
        "Picture Format" => picture_format(row, app),
        "Shape Format" => shape_format(row, app),
        "SmartArt Design" => smart_art_design(row, app),
        "Outlining" => outlining(row, app),
        "Chart Design" => chart_design(row, app),
        _ => home(row, app),
    }
}

#[cfg(test)]
mod tests;
