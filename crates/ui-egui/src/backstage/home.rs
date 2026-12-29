//! File › Home and File › Open: the greeting with templates and recent documents, and the Open
//! page's Browse buttons over the same recent list.

use std::borrow::Cow;
use std::path::PathBuf;

use craft::behavior::{ColumnKey, ColumnWidth, Flow, IconId, Proposal, SelectionChange, keyed};
use craft::theme::variant::Tone;
use craft::theme::{Emphasis, Variant};
use craft::ui::buttons::Button;
use craft::ui::contract::{
    ActivateOn, Bind, BodyCx, CollectionEvent, ColumnSpec, CommandSet as _, Commands as _, Gap, Props as _, Remember as _, SelectMode, Show as _,
    ShowCollection as _, ShowContainer as _, Sizing, clicked,
};
use craft::ui::display::{Badge, Elide, Picture, PictureSize, Shade, Text};
use craft::ui::list::{LeadColumn, ListRow, RowEvent, ThumbAspect, ThumbPoints, ThumbSize, TrailingFace, TrailingPart};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::{Env, Label, ThemeScope};
use craft::ui::shell::{
    RecentFile, RecentSort, RecentView, ShellWords, StartAction, StartLayout, StartPlace, StartRecentCommands, StartScreen, Template,
};
use craft::ui::style::DataColor;
use craft::ui::table::Table;
use egui::{Color32, Ui};
use serde_json::json;

use super::{HOME_TEMPLATES, TEMPLATES, TemplateThumbs, error_line, heading, label, open_recent, thumbs};
use crate::WordApp;

/// A template card for each of `list` (display label, `file.new` id), named in the interface language.
pub(super) fn template_cards(list: &[(&str, &str)]) -> Vec<Template> {
    list.iter().map(|(name, id)| Template::new(*id, crate::i18n::tc("template", name).to_string(), "")).collect()
}

/// Like recent timestamps, the file manager runs outside thread-local automation roots.
/// Don't offer it on a confined frame or while an agent is linked.
fn can_reveal(app: &WordApp) -> bool {
    craft::platform::open::CAN_REVEAL && app.agent_roots().is_none() && wordcraft_engine::file_access::current().is_none()
}

#[cfg(not(target_arch = "wasm32"))]
fn reveal_recent(app: &mut WordApp, path: PathBuf) {
    if !can_reveal(app) || app.backstage_state.reveal.is_some() {
        return;
    }
    let (send, receive) = std::sync::mpsc::channel();
    app.backstage_state.open_error = None;
    app.backstage_state.dismiss_reveal = false;
    app.backstage_state.reveal = Some(receive);
    let ctx = app.ctx.clone();
    let viewport = app.active_viewport();
    app.host.jobs().spawn(
        "show-in-folder",
        Box::new(move || {
            let _ = send.send(craft::platform::open::reveal(&path));
            if let Some(ctx) = ctx {
                ctx.request_repaint_of(viewport);
            }
        }),
    );
    // A failed worker spawn drops the sender without waking the window.
    poll_reveal(app);
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn poll_reveal(app: &mut WordApp) {
    use std::sync::mpsc::TryRecvError;
    let state = &mut app.backstage_state;
    let Some(reply) = &state.reveal else { return };
    let error = match reply.try_recv() {
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Some(tl!(craft::platform::open::REVEAL_FAILED.english).to_owned()),
        Ok(result) => result.err().map(|message| tl!(&message).to_owned()),
    };
    state.reveal = None;
    if std::mem::take(&mut state.dismiss_reveal) {
        return;
    }
    state.open_error = error;
    if let Some(message) = state.open_error.clone() {
        crate::announce::say(app, message);
    }
}

/// Runs what the user did on a start screen or recent list. A failed open stays on the page as its
/// error (`BackstageState::open_error`); a later success clears it.
fn run_actions(app: &mut WordApp, actions: Vec<StartAction>) {
    for action in actions {
        match action {
            StartAction::New | StartAction::MoreTemplates => app.ui.backstage_page = "new".into(),
            StartAction::Open => {
                let _ = app.run("ui.openFileDialog", json!({}));
            }
            StartAction::OpenRecent(path) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    app.backstage_state.dismiss_reveal = app.backstage_state.reveal.is_some();
                }
                let failed = open_recent(app, &path.to_string_lossy()).err();
                if failed.is_none() {
                    app.canvas.focus_page_after_pass();
                }
                app.backstage_state.open_error = failed;
            }
            StartAction::RemoveRecent(path) => {
                let _ = app.run("ui.recentRemove", json!({"path": path.to_string_lossy()}));
            }
            StartAction::ClearRecent => {
                let _ = app.run("ui.recentClear", json!({}));
            }
            StartAction::UseTemplate(id) => {
                let _ = app.run("file.new", json!({"template": id}));
                app.ui.backstage = false;
                app.canvas.focus_page_after_pass();
            }
            #[cfg(not(target_arch = "wasm32"))]
            StartAction::RevealRecent(path) => reveal_recent(app, path),
            // Pins and pinned folders are not part of File.
            _ => {}
        }
    }
}

/// Home: a greeting, Blank plus a short row of templates with a link to New, then Recent.
pub(super) fn home(ui: &mut Ui, app: &mut WordApp) {
    use craft::ui::buttons::Link;

    use super::{Pad, Row, Stack, SurfaceKind, TypeRole};

    // The fixed-zoom template grid leaves one inline gap before the first card.
    fn aligned(ui: &mut Ui, mut body: impl FnMut(&mut Ui)) {
        let _ = Row::new().fill_width().gap(Gap::None).show(ui, |ui, _| {
            ui.add_space(Env::of(ui).tokens.space.gap.inline);
            body(ui);
        });
    }

    let ctx = ui.ctx().clone();
    let hour = wordcraft_engine::cmd::local_now().3.0;
    let greeting = if hour < 12 {
        "Good morning"
    } else if hour < 18 {
        "Good afternoon"
    } else {
        "Good evening"
    };
    if let Some(error) = app.backstage_state.open_error.clone() {
        error_line(ui, &error);
    }
    let mut actions = Vec::new();
    let cards = template_cards(&TEMPLATES[..HOME_TEMPLATES.min(TEMPLATES.len())]);
    let store = thumbs::store(&ctx);
    let region = app.session.region();
    let (wide, high) = thumbs::page_aspect(&region);
    let source = TemplateThumbs::of(app, &ctx);
    let (mut view, mut sort) = (RecentView::List, RecentSort::Opened);
    let out = StartScreen::new(Bind::bound(&mut view), Bind::bound(&mut sort), &[])
        .layout(StartLayout::Greeting)
        // The File rail beside the page has New and Open; production's Home had no second pair.
        .offers_new(false)
        .offers_open(false)
        .section(StartPlace::BeforeRecent, |ui, _| {
            aligned(ui, |ui| {
                let _ = Text::new(label(greeting)).role(TypeRole::PageTitle).show(ui);
            });
        })
        .templates(&cards)
        // Keep both File pages' recent rows alike, inside the greeting's scroll area on Home.
        .max_recent(0)
        .section(StartPlace::AfterSections, |ui, _| {
            aligned(ui, |ui| {
                let _ = Stack::new().fill_width().gap(Gap::Section).show(ui, |ui, _| {
                    // A link's text contrast is defined on a panel.
                    let panel = Stack::new().id_salt("more-templates-panel").surface(SurfaceKind::Panel).pad(Pad::Control);
                    let more = panel.show(ui, |ui, _| clicked(&Link::new(label("More templates →")).id_salt("more-templates").show(ui)));
                    if more.inner == Some(true) {
                        actions.push(StartAction::MoreTemplates);
                    }
                    if app.ui.recent_shown() > 0 {
                        actions.extend(recent_list(ui, app));
                    }
                });
            });
        })
        .picture_aspect(wide, high)
        .card_zoom(1.0)
        .page_paper(DataColor::new(Color32::WHITE))
        .thumbnails(&store, &source)
        .show(ui);
    run_actions(app, out.actions);
    run_actions(app, actions);
}

/// Open: Browse for a file, then the recent documents.
pub(super) fn open(ui: &mut Ui, app: &mut WordApp) {
    heading(ui, "Open");
    if clicked(&Button::new(label("Browse…")).id_salt("open-browse").show(ui)) {
        let _ = app.run("ui.openFileDialog", json!({}));
    }
    // Linux and the BSDs (#576): the system dialog needs a file chooser portal or zenity; when it
    // doesn't show up, WordCraft's own browser is always one click away.
    #[cfg(all(unix, not(target_os = "macos"), not(target_arch = "wasm32")))]
    if clicked(
        &Button::new(label("Browse in WordCraft…"))
            .id_salt("open-browse-own")
            .tooltip(tl!("Open a file with WordCraft's own browser when the system file dialog doesn't appear.").to_owned())
            .show(ui),
    ) {
        let _ = app.run("ui.fileBrowser", json!({"purpose": "open"}));
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_arch = "wasm32")))]
    if app.object_pick_pending() && clicked(&Button::new(label("Continue Insert Object…")).id_salt("open-recover-object").show(ui)) {
        let _ = app.run("ui.fileBrowser", json!({"purpose": "object"}));
    }
    if let Some(error) = app.backstage_state.open_error.clone() {
        error_line(ui, &error);
    }
    let actions = recent_list(ui, app);
    run_actions(app, actions);
}

fn recent_list(ui: &mut Ui, app: &mut WordApp) -> Vec<StartAction> {
    // Only this section uses the roomier text and file icons.
    super::Stack::new()
        .fill_width()
        .gap(Gap::Stack)
        .theme(ThemeScope::new().density(craft::theme::Size::Comfortable))
        .command_scope(StartRecentCommands::SCOPE)
        .show(ui, |ui, cx| recent_rows(ui, cx, app))
        .inner
        .unwrap_or_default()
}

const NAME: ColumnKey = ColumnKey::new("name");
const MODIFIED: ColumnKey = ColumnKey::new("modified");
const REMOVE: TrailingPart = TrailingPart::new(0);

/// Table's built-in headers offer column actions. These two captions only describe the fixed layout.
fn recent_headers(ui: &mut Ui, date_width: f32, modified: &Label) {
    let env = Env::of(ui);
    let height = env.tokens.typography.label.line_height;
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), height));
    let (date, name) = Flow::new(rect, env.direction.is_rtl()).take_end(date_width);
    for (text, cell) in [(label("Name"), name.rect()), (modified.clone(), date)] {
        let inset = env.tokens.space.gap.inline.min(cell.width() * 0.5);
        let caption = Text::new(text).role(super::TypeRole::Label).shade(Shade::Muted).elide(Elide::End);
        let response = caption.show_at(ui, cell.shrink2(egui::vec2(inset, 0.0)));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_role(egui::accesskit::Role::ColumnHeader);
            node.clear_value();
        });
    }
}

fn recent_rows(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp) -> Vec<StartAction> {
    let recent = super::recent::files(ui, app);
    let env = Env::of(ui);
    let words = env.words::<ShellWords>();
    // A single collection has a label, not a tab switcher.
    let mut badge = Badge::new(label("Recent")).variant(Variant::look(Emphasis::Solid, Tone::Accent));
    let gap = env.tokens.space.gap.inline;
    let size = badge.measure_in(ui, Proposal::Ideal) + egui::vec2(2.0 * gap, gap);
    let (_, rect) = ui.allocate_space(egui::vec2(size.x.min(ui.available_width()), size.y));
    let _ = badge.show_at(ui, rect);
    if recent.is_empty() {
        let empty = if app.ui.backstage_page == "open" { label("Documents you open will show up here.") } else { words.no_recent.clone() };
        let _ = Text::new(empty).shade(Shade::Muted).show(ui);
        return Vec::new();
    }
    let mut lead = cx.keep::<Option<PathBuf>>().clone().filter(|path| recent.iter().any(|f| &f.path == path));
    let mut actions = Vec::new();
    while let Some((command, _)) = cx.take_command::<StartRecentCommands>() {
        match (command, lead.as_ref()) {
            (StartRecentCommands::Open, Some(path)) => actions.push(StartAction::OpenRecent(path.clone())),
            (StartRecentCommands::Remove, Some(path)) => actions.push(StartAction::RemoveRecent(path.clone())),
            (StartRecentCommands::Clear, _) => actions.push(StartAction::ClearRecent),
            (StartRecentCommands::Reveal, Some(path)) if can_reveal(app) => actions.push(StartAction::RevealRecent(path.clone())),
            _ => {}
        }
    }

    let modified = label("Last Modified");
    // Reserve the same row height independently of the decorative file type icon.
    let row_height = ThumbSize::Custom(ThumbPoints::new(env.tokens.size.thumb.lg.round() as u16));
    let control = env.tokens.size.control.md;
    let date_width = control * if ui.available_width() >= 14.0 * control { 5.0 } else { 4.5 };
    recent_headers(ui, date_width, &modified);
    let columns = vec![
        ColumnSpec::new(NAME, label("Name"), ColumnWidth::fill(1.0)),
        ColumnSpec::new(MODIFIED, modified.clone(), ColumnWidth::Fixed(date_width)),
    ];
    let files = keyed(&recent, |file: &RecentFile| file.path.clone()).with_text(|file| Cow::Borrowed(file.name.as_str()));
    let table = Table::<PathBuf>::new(label("Recent"), columns)
        .header(false)
        .select(SelectMode::Single)
        .deletable(true)
        .activate(ActivateOn::Click)
        .sizing(Sizing::FillWidth)
        .natural_height(true)
        .show_items(ui, &files, &mut |path, icx| {
            let Some(file) = recent.iter().find(|f| &f.path == path) else { return ListRow::new(Label::Empty) };
            let folder = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
            let remove = words.remove_recent.fill(&[("name", file.name.as_str())]);
            let close = TrailingFace::Icon(IconSpec::svg(IconId::new("close")));
            // A thumbnail slot always draws a frame. The paper is the icon's own outline.
            let icon = Picture::painter(Label::Empty, ThumbAspect::new(15, 16), super::recent::file_icon(file))
                .extent(PictureSize::Thumb(ThumbSize::Medium));
            let row = ListRow::new(file.name.clone())
                .cells(icx.cells())
                .layer(true)
                .detail(folder.clone())
                .tooltip(path.display().to_string())
                .trailing_part_revealed(REMOVE, close, remove)
                .thumb_height(row_height)
                .lead_column(LeadColumn::new(Label::Empty).field(icon, |_| {}));
            let Some(date) = &file.note else { return row };
            let name = crate::i18n::fmt(
                tl!("{name}, {folder}, {column} {date}"),
                &[("name", file.name.as_str()), ("folder", folder.as_str()), ("column", modified.as_str()), ("date", date.as_str())],
            );
            row.cell(MODIFIED, date.clone()).cell_muted(MODIFIED).accessible_name(name)
        });
    for event in table.events {
        match event {
            CollectionEvent::Activate(path) => {
                lead = Some(path.clone());
                actions.push(StartAction::OpenRecent(path));
            }
            CollectionEvent::LeadMoved { key, .. } => lead = Some(key),
            CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } if !keys.is_empty() => lead = keys.into_iter().last(),
            CollectionEvent::Delete(paths) => actions.extend(paths.into_iter().map(StartAction::RemoveRecent)),
            CollectionEvent::Item(path, RowEvent::Trailing { part, .. }) if part == REMOVE => actions.push(StartAction::RemoveRecent(path)),
            _ => {}
        }
    }
    if lead.is_some() {
        let _ = Menu::context(words.recent_menu.clone(), &table.response).show(ui, |ui, _| {
            let _ = MenuItem::command(StartRecentCommands::Open).show(ui);
            let _ = MenuItem::command(StartRecentCommands::Remove).show(ui);
            let _ = MenuItem::command(StartRecentCommands::Clear).show(ui);
            #[cfg(not(target_arch = "wasm32"))]
            if can_reveal(app) {
                let _ = MenuItem::command(StartRecentCommands::Reveal).enabled(app.backstage_state.reveal.is_none()).show(ui);
            }
        });
    }
    *cx.keep::<Option<PathBuf>>() = lead;
    actions
}
