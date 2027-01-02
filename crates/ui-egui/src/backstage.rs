//! File tab (Backstage): Home/New, Open, Info, Save As, Print, Export, Close, Options, About.

mod home;
mod new_page;
mod pages;
mod recent;
mod thumbs;

pub(crate) use recent::Details as RecentDetails;

use std::cell::Cell;

use craft::behavior::{Flow, IconId};
use craft::keymap::CommandRef;
use craft::theme::variant::Tone;
use craft::theme::{CustomVariant, RadiusStep, Rgba, States, Tokens, Variant, VariantLook};
use craft::ui::buttons::icon_button::IconButtonStyleKey;
use craft::ui::buttons::{Button, ControlPlace, IconButton};
use craft::ui::contract::{
    BodyCx, CollectionEvent, Commands as _, Gap, LeastWidth, Pad, Props as _, Scroll, Show as _, ShowContainer as _, Sizing, clicked, pad_of,
};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::Notice;
use craft::ui::primitives::{Glyph, HAlign, IconSpec, paint_icon};
use craft::ui::runtime::env::{Env, Label, with_env};
use craft::ui::runtime::inspect;
use craft::ui::style::{DataColor, SurfaceKind, TypeRole, UiTokens, rgba_color};
use egui::Ui;
use serde_json::json;

use crate::WordApp;
pub(crate) use thumbs::TemplateThumbs;

/// The side menu: page id, label and icon (#1714).
const PAGES: [(&str, &str, &str); 11] = [
    ("home", "Home", "railHome"),
    ("new", "New", "railNew"),
    ("open", "Open", "railOpen"),
    ("info", "Info", "railInfo"),
    ("recover", "Recover", "railRecover"),
    ("save", "Save", "railSave"),
    ("saveAs", "Save As", "railSaveAs"),
    ("print", "Print", "railPrint"),
    ("export", "Export", "railExport"),
    ("close", "Close", "railClose"),
    ("options", "Options", "railOptions"),
];

/// The Backstage pages' keytips, as Word's (#4960): Alt, F, then a letter. One badge per page: Word's
/// older Print Preview key (V) is not shown.
pub(crate) const KEYTIPS: [(&str, &str); 10] = [
    ("home", "H"),
    ("new", "N"),
    ("open", "O"),
    ("info", "I"),
    ("save", "S"),
    ("saveAs", "A"),
    ("print", "P"),
    ("export", "E"),
    ("close", "C"),
    ("options", "T"),
];

/// What the File page itself answers to: Escape and the back button close it, Enter prints on the
/// Print sub-page. One page scope (not raw key reads) so a dialog over the page, the file chooser
/// included, takes Escape first, and so the Print page gets Enter with nothing focused: the shell
/// routes keys to the page's own scope only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, craft::ui::contract::CommandSet)]
#[command(prefix = "backstagePage", scope = "backstagePage")]
enum BackstagePageCommand {
    /// Leave File and return to the document.
    #[command(label = "Back", default = "Escape")]
    Back,
    /// Print the document; acts only while the Print page shows.
    #[command(label = "Print", default = "Enter")]
    Print,
}

/// The scope of the File page, which the shell's page slot is an instance of.
pub(crate) fn scope() -> craft::ui::runtime::commands::CommandScope {
    <BackstagePageCommand as craft::ui::runtime::commands::CommandSet>::SCOPE
}

/// A personal template: what the gallery needs of a listing entry.
type PersonalTemplate = wordcraft_engine::cmd::user_templates::PersonalTemplate;

/// The templates folder setting and the listing File › New shows for it.
#[derive(Clone)]
pub(crate) struct PersonalListing {
    /// The settings the listing was read for; a different folder setting reads it again.
    key: (Option<String>, Option<std::path::PathBuf>),
    /// The folder the listing is of, when there is one.
    folder: Option<std::path::PathBuf>,
    /// Its templates.
    templates: Vec<PersonalTemplate>,
}

/// What the File page keeps for its window between passes: the errors it shows, the personal
/// template listing and the New page's search text.
#[derive(Default)]
pub(crate) struct BackstageState {
    /// Ask for the first template's keyboard focus once, on the initial Home page only.
    pub(crate) focus_on_launch: bool,
    /// Why the last attempt to open a recent document failed.
    pub(crate) open_error: Option<String>,
    /// File › Open's live notice when Browse failed before the first document.
    pub(crate) browse_error: Option<String>,
    /// The Save As page's write-failure message ([`WordApp::fail_save_as`]): this page skips the
    /// status bar, so a failed write (no permission, disk full, a bad path) says why here.
    pub(crate) save_as_error: Option<String>,
    /// Why the last attempt to open a personal template failed.
    pub(crate) personal_error: Option<String>,
    /// The personal templates as last read (when New was shown, the folder setting changed, or
    /// Refresh); `None` reads them on the next pass of New.
    personal: Option<PersonalListing>,
    /// The New page's search text.
    pub(crate) query: String,
}

impl BackstageState {
    /// Forgets every error message, so none comes back when File is opened next time.
    pub(crate) fn clear_errors(&mut self) {
        self.open_error = None;
        self.browse_error = None;
        self.save_as_error = None;
        self.personal_error = None;
    }
}

/// `text` in the interface language, as a framework label.
fn label(text: &str) -> Label {
    Label::from(tl!(text).to_owned())
}

/// A page's heading: the page's largest text, in the role the framework's start screen gives the Home page's
/// greeting, so every File page's title has one size (production: 26 pt semibold over 15 pt sections).
fn heading(ui: &mut Ui, text: &str) {
    // Production's page title is large (26 pt semibold), well above its 15 pt section headings: the one role above
    // the section headings' is the display role.
    let _ = Text::new(label(text)).role(TypeRole::Display).show(ui);
}

/// A section heading inside a page, a step under the page's title: production's 15 pt semibold, the heading role.
fn subheading(ui: &mut Ui, text: &str) {
    let _ = Text::new(label(text)).role(TypeRole::Heading).show(ui);
}

/// An error message on a page.
fn error_line(ui: &mut Ui, text: &str) {
    let _ = Notice::new(Tone::Bad, text.to_owned()).show(ui);
}

/// The keys a collection's events activated, in order.
fn activated<K, E>(events: Vec<CollectionEvent<K, E>>) -> Vec<K> {
    events
        .into_iter()
        .filter_map(|event| match event {
            CollectionEvent::Activate(key) => Some(key),
            _ => None,
        })
        .collect()
}

/// What the side menu asked for this pass; the page acts after the menu is shown, so no closure of
/// the menu holds the app.
#[derive(Default)]
struct MenuChoice {
    about: Cell<bool>,
    discord: Cell<bool>,
}

/// The File page, shown in the shell's page slot: the side menu and the active page. Without a
/// document only the Home, New, Open and Options pages work. Back and Escape close it.
pub(crate) fn show(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp) {
    let ctx = ui.ctx().clone();
    // No document open (#1129): only the pages that open or create one, and Options.
    let has_document = app.has_document();
    if !has_document && !works_without_document(&app.ui.backstage_page) {
        app.ui.backstage_page = "home".into();
    }
    while let Some((command, _)) = cx.take_command::<BackstagePageCommand>() {
        match command {
            BackstagePageCommand::Back => {
                let _ = app.run("ui.backstage", json!({"value": false}));
                app.canvas.focus_page_after_pass();
            }
            // PLAN: `print_requested(app, ctx)` is chrome-w10's new `pub(crate)` fn in print_page.rs (S-L263).
            BackstagePageCommand::Print if app.ui.backstage_page == "print" => crate::print_page::print_requested(app, &ctx),
            BackstagePageCommand::Print => {}
        }
    }
    // The page band, the window's move band, lies over the top of the window; the controls start below it. The side
    // menu's back button clears it. The page's own margin (production's 30 pt over its title) already reaches below a
    // title bar's height, so only what the band takes past that margin is cleared there.
    let band = cx.shell().and_then(|shell| shell.page_band()).map_or(0.0, |band| band.rect.height());
    let env = craft::ui::runtime::env::Env::of(ui);
    let page_pad = pad_of(&env.tokens, Pad::Page);
    let page_band = (band - page_pad).max(0.0);
    let choice = MenuChoice::default();
    let current = app.ui.backstage_page.clone();
    let show_discord = app.ui.show_discord;
    // The row starts at the reading start, so the side menu is at the right in a mirrored interface.
    let panes = Row::new().fill();
    let panes = if current == "home" { panes.gap(Gap::None) } else { panes };
    let _ = panes.show(ui, |ui, _| {
        side_menu(ui, band, &current, has_document, show_discord, &choice);
        if current == "home" {
            // Keep the former page top plus StartScreen's regular inset. Its new margin already
            // supplies part of that space inside the scrolling canvas.
            let top = band.max(page_pad) + pad_of(&env.tokens, Pad::Regular);
            let _ = Stack::new().fill().surface(SurfaceKind::Canvas).show(ui, |ui, _| {
                ui.add_space((top - pad_of(&env.tokens, Pad::PageMargin)).max(0.0));
                with_env(
                    ui,
                    |overrides| {
                        overrides.values.set(craft::ui::shell::GreetingInset::PageMargin);
                    },
                    |ui| page_body(ui, app, &current),
                );
            });
            return;
        }
        let print = current == "print";
        // Stacked rows' spacing between a page's controls, as production's (Browse… over Browse in WordCraft…).
        // The page stands on the window's background (production's `t.ribbon`, #f9f9f9 light), not the white panel,
        // a page's margin off the window and the side menu (production's 40 pt sides, 30 pt top).
        let mut body = Stack::new().fill().pad(Pad::Page).gap(Gap::Stack).surface(SurfaceKind::Background);
        // The Print page fills the pane and scrolls its settings and its preview itself (#1156).
        if !print {
            body = body.scroll(Scroll::vertical());
        }
        let _ = body.show(ui, |ui, _| {
            ui.add_space(page_band);
            page_body(ui, app, &current);
        });
    });
    if choice.about.get() {
        let _ = crate::dialogs::open(app, "about", &json!({}));
    }
    if choice.discord.get() {
        let _ = app.run("ui.discord", json!({}));
    }
}

/// The active page's body.
fn page_body(ui: &mut Ui, app: &mut WordApp, page: &str) {
    // The personal templates are read once per visit to New: a page that is not New drops the
    // listing, so the next visit reads the folder again (a stale listing is re-read by New).
    if page != "new" {
        app.backstage_state.personal = None;
    }
    // Consume the launch request on the first real pass, even if another page opened before Home.
    let focus_on_launch = !craft::ui::runtime::measure::active(ui.ctx()) && std::mem::take(&mut app.backstage_state.focus_on_launch);
    match page {
        "home" if focus_on_launch => {
            let ctx = ui.ctx().clone();
            craft::ui::runtime::focus::request_first_in(&ctx, || home::home(ui, app));
        }
        "new" => new_page::show(ui, app),
        "open" => home::open(ui, app),
        "saveAs" => pages::save_as(ui, app),
        "info" => pages::info(ui, app),
        "recover" => pages::recovery(ui, app),
        "print" | "export" => pages::export(ui, app),
        "options" => crate::options::page(app, ui),
        _ => home::home(ui, app),
    }
}

// Keep the command's focus ring and hit square, but leave its surface clear in every state.
// SideMenu would paint a hover band across the whole target, beyond the arrow's outline.
const BACK: CustomVariant = CustomVariant::new::<IconButtonStyleKey>("wordcraft.file-back", |tokens: &Tokens| {
    let clear = Rgba::TRANSPARENT;
    let ink = tokens.color.text.on_strong;
    VariantLook::new(States::new(clear, clear, clear, clear), States::new(ink, ink, ink, ink.with_alpha(110))).radius(RadiusStep::Full)
});

/// The return arrow uses the button's current ink and a larger drawing inside its square hit area.
#[derive(craft::ui::contract::MemoProps)]
struct BackArrow;

impl Glyph for BackArrow {
    fn directional(&self) -> bool {
        true
    }

    fn paint(&self, painter: &egui::Painter, tokens: &UiTokens, rect: egui::Rect, color: egui::Color32, mirrored: bool) {
        let icon = IconSpec::svg(IconId::new(if mirrored { "railBackRtl" } else { "railBack" })).data_color(DataColor::new(color));
        let square = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(tokens.size.icon.lg * 1.6));
        paint_icon(painter, tokens, craft::i18n::Direction::Ltr, square, &icon);
    }
}

fn back_button(ui: &mut Ui) {
    // Centre the hit square on the same leading column as Home. Its sides stay inert (#3041).
    let env = Env::of(ui);
    let pad = &env.tokens.space.pad;
    let icon = env.tokens.size.icon.lg;
    let side = icon + 2.0 * pad.segment;
    // The header contributes to the rail's intrinsic width. Claim only the icon column.
    let width = icon + 2.0 * pad.roomy;
    let available = ui.available_rect_before_wrap();
    let (_, mut row) = ui.allocate_space(egui::vec2(width, side));
    row.max.x = available.right();
    let (column, _) = Flow::new(row, env.direction.is_rtl()).take_start(width);
    let hit = egui::Rect::from_center_size(column.center(), egui::Vec2::splat(side));
    let back = IconButton::command(IconSpec::glyph(&BackArrow), BackstagePageCommand::Back).variant(Variant::Custom(BACK)).show_at(ui, hit);
    if back.enabled() && back.hovered() {
        // The side menu's 10% hover and 18% press layers, confined to the inside of the ring.
        let ink = env.tokens.color.text.on_strong.with_alpha(if back.held { 46 } else { 26 });
        ui.painter().circle_filled(hit.center(), icon * 0.72, rgba_color(ink));
    }
}

/// The side menu: Back, one button per page (the page buttons are one inspected region, from which
/// the keytips take their rects), then About and the community link unless the user turned the
/// community button off, as the title bar's pill does.
fn side_menu(ui: &mut Ui, band: f32, current: &str, has_document: bool, show_discord: bool, choice: &MenuChoice) {
    use std::sync::{Arc, LazyLock};

    use craft::theme::{ColorToken, Mode, SUITE_DEFAULT, ThemeDef, builtins};
    use craft::ui::runtime::env::{Env, ThemeScope};

    // Only the File rail uses WordCraft's soft blue under the brand ink. An accent seed alone
    // would lighten it to contrast with the window, as for a small button.
    static DARK_RAIL: LazyLock<Option<Arc<ThemeDef>>> = LazyLock::new(|| {
        let mut theme = builtins().iter().find(|theme| theme.id.as_str() == SUITE_DEFAULT)?.clone();
        theme.pins.dark.refs.insert(ColorToken::AccentStrong, ColorToken::AccentSoft);
        Some(Arc::new(theme))
    });
    let mut menu = Stack::new();
    if Env::of(ui).view().mode() == Mode::Dark
        && let Some(theme) = DARK_RAIL.as_ref()
    {
        menu = menu.theme(ThemeScope::new().theme(theme.clone()));
    }
    // At least the side menu's width and as tall as the window, About at its foot (production's 200 pt full-height
    // rail); its rows are the side menu place's (production's 38 pt rows of 14 pt names).
    let _ = menu
        .sizing(Sizing::FillHeight)
        .least_width(LeastWidth::SideMenu)
        .surface(SurfaceKind::Brand)
        .label(label("File"))
        // v0.19.1's row pitch (~42 pt against the 38 pt rows): the theme's tight gap between the page rows.
        .gap(Gap::Tight)
        .scroll(Scroll::vertical())
        .header(move |ui, _| {
            ui.add_space(band);
            back_button(ui);
        })
        // The community link above About, both at the reading start, as production's bottom links: rows of the side
        // menu place too, so they read in the rail's white ink over the brand colour, not a panel button's dark ink.
        .footer(move |ui, _| {
            with_env(
                ui,
                |overrides| {
                    overrides.values.set(ControlPlace::SideMenu);
                },
                |ui| footer_links(ui, show_discord, choice),
            );
        })
        .show(ui, |ui, _| {
            let _ = inspect::record(ui, crate::keytips::backstage_region(), |ui| {
                // The rows are the side menu place's: production's 38 pt rows of 14 pt names.
                with_env(
                    ui,
                    |overrides| {
                        overrides.values.set(ControlPlace::SideMenu);
                    },
                    |ui| page_rows(ui, current, has_document),
                );
            });
        });
}

/// The side menu's foot: the community link (unless the user turned it off) above About.
fn footer_links(ui: &mut Ui, show_discord: bool, choice: &MenuChoice) {
    if show_discord {
        // The face paints the translated name, which is also the accessible name, so it starts with what is seen.
        let button = menu_button("Discord community", crate::icons::id("discordPill")).id_salt("backstage-discord");
        if clicked(&button.show(ui)) {
            choice.discord.set(true);
        }
    }
    if clicked(&menu_button("About", IconId::new("railAbout")).id_salt("backstage-about").show(ui)) {
        choice.about.set(true);
    }
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let _ = menu_button("Exit", crate::icons::id("closeOutline")).id_salt("backstage-exit").command(CommandRef::new("ui.quit")).show(ui);
}

/// All destinations use the same leading icon slot and text column, including the footer.
fn menu_button(name: &str, icon: IconId) -> Button<'static> {
    Button::new(label(name)).icon(icon).variant(Variant::GHOST).sizing(Sizing::FillWidth).align(HAlign::Start)
}

/// The side menu's page rows, one full-width button per page.
fn page_rows(ui: &mut Ui, current: &str, has_document: bool) {
    for (id, name, icon) in PAGES {
        // No document open (#1129): Info, Save, Save As, Print and Export are greyed out.
        let on = has_document || works_without_document(id);
        let _ = menu_button(name, crate::icons::id(icon))
            .id_salt(("backstage-page", id))
            .command(CommandRef::with_params("ui.backstage", json!({ "value": true, "page": id })))
            .selected(current == id)
            .enabled(on)
            .show(ui);
    }
}

/// Opens a side-menu page, as a click on it (or its keytip) does. Without a document only the
/// pages that work without one open.
pub(crate) fn go_to_page(app: &mut WordApp, id: &str) {
    if !app.has_document() && !works_without_document(id) {
        app.ui.backstage_page = "home".into();
        return;
    }
    match id {
        // A document without a file goes to the Save As page (as in Word) instead
        // of `file.save`, which would also open the native Save As dialog.
        // In the browser a save is a download, so it saves right away.
        "save" if app.session.path.is_none() && !app.browser_saves() => {
            app.ui.backstage_page = "saveAs".into();
        }
        "save" => {
            let r = if app.user_origin { app.run("file.save", json!({})) } else { app.execute("file.save", json!({})) };
            if r.is_ok_and(|v| v.get("saved").and_then(serde_json::Value::as_bool) == Some(true) || v.get("downloaded").is_some()) {
                app.ui.backstage = false;
                app.canvas.focus_page_after_pass();
            } else if app.user_origin {
                app.ui.backstage_page = "saveAs".into();
            }
        }
        "saveAs" => {
            app.ui.backstage_page = "saveAs".into();
        }
        _ => app.ui.backstage_page = id.into(),
    }
}

/// The Backstage pages that work while no document is open (#1129).
fn works_without_document(page: &str) -> bool {
    matches!(page, "home" | "new" | "open" | "options")
}

/// The built-in templates in gallery order: display label and the `file.new` template id.
const TEMPLATES: [(&str, &str); 5] =
    [("Blank document", "blank"), ("Studio handbook", "sample"), ("Letter", "letter"), ("Résumé", "resume"), ("Report", "report")];

/// How many templates Home shows before "More templates" (the rest are on New).
const HOME_TEMPLATES: usize = 4;

/// The templates whose English or translated label, or id, contains `query` (case-insensitive;
/// the id lets "resume" find "Résumé"); all of them for an empty query.
fn matching_templates(query: &str) -> Vec<(&'static str, &'static str)> {
    let q = query.trim().to_lowercase();
    TEMPLATES
        .into_iter()
        .filter(|(label, id)| {
            q.is_empty() || id.contains(&q) || label.to_lowercase().contains(&q) || crate::i18n::tc("template", label).to_lowercase().contains(&q)
        })
        .collect()
}

/// The personal templates whose name, title or category contains `query` (case-insensitive);
/// all of them for an empty query.
fn matching_personal(query: &str, list: &[PersonalTemplate]) -> Vec<PersonalTemplate> {
    let q = query.trim().to_lowercase();
    let has = |s: &str| s.to_lowercase().contains(&q);
    list.iter().filter(|p| q.is_empty() || has(&p.label) || has(&p.category) || p.title.as_deref().is_some_and(has)).cloned().collect()
}

/// Make a new document from the personal template at `path` and close File; a template that
/// can't be read keeps File open so the gallery can say why.
fn open_personal(app: &mut WordApp, path: &str) -> Result<(), String> {
    app.run("file.newFromTemplate", json!({"path": path}))?;
    app.ui.backstage = false;
    app.canvas.focus_page_after_pass();
    Ok(())
}

/// Open a file from the Recent list. A file that can't be opened (deleted, moved, unreadable)
/// leaves File open so the list can say why, rather than closing it on a greyed-out window.
pub(crate) fn open_recent(app: &mut WordApp, path: &str) -> Result<(), String> {
    app.open_file(path, None)?;
    app.ui.backstage = false;
    Ok(())
}

#[cfg(test)]
mod tests;
