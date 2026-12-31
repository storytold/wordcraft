//! Command search: a `CommandPalette` in its in-place face, over the registry's commands.

use std::sync::Arc;

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Props as _, Show as _, TooltipSpec};
use craft::ui::menu::search::{HelpEntry, SearchIndex, SearchWords, Synonyms};
use craft::ui::patterns::panels::{CommandPalette, PaletteFace};
use craft::ui::runtime::env::{Env, EnvView, Label, WordTemplate, with_env};
use craft::ui::runtime::inspect;
use craft::ui::style::{FieldLook, ModalBackdrop};
use egui::Ui;
use serde_json::json;

use crate::WordApp;

/// The search's entries and their index, kept between passes. Building the index folds every command's labels, so it
/// is built again only when the commands or the interface language change, not in every pass the field shows.
pub(crate) struct SearchCache {
    registry: Arc<wordcraft_engine::Registry>,
    lang: &'static str,
    entries: Vec<HelpEntry>,
    pub(crate) index: Arc<SearchIndex>,
}

impl SearchCache {
    /// `kept` while it was built from `app`'s registry in the current language, else the entries and index built
    /// again, their labels resolved and folded as `view` reads them.
    fn for_pass(kept: Option<SearchCache>, app: &WordApp, view: &EnvView<'_>) -> SearchCache {
        let lang = crate::i18n::current().code();
        match kept {
            Some(cache) if cache.lang == lang && Arc::ptr_eq(&cache.registry, &app.session.registry) => cache,
            _ => {
                let entries = help_entries(app);
                let index = Arc::new(SearchIndex::new(view, &entries, &Synonyms::of(&view.words::<SearchWords>())));
                SearchCache { registry: Arc::clone(&app.session.registry), lang, entries, index }
            }
        }
    }
}

/// One help entry for each registry command Search offers: its label, with the English label so a search in
/// English finds it in any language. Paper Color opens the selector in Options instead of running with no
/// value, since Search is an interactive entry point.
pub(crate) fn help_entries(app: &WordApp) -> Vec<HelpEntry> {
    app.session
        .registry
        .all()
        .iter()
        .filter(|c| !crate::dialogs::NOT_IN_SEARCH.contains(&c.id))
        .map(|c| {
            let command = if c.id == "view.paperColor" || c.id == "view.textSmoothing" {
                CommandRef::with_params("file.options", json!({"pane": "general"}))
            } else {
                CommandRef::new(c.id)
            };
            let entry = HelpEntry::new(command, tl!(c.label).to_string()).with_english(c.label.to_string());
            match crate::app::command_board::location_path(c.location) {
                Some(path) => entry.with_path(path.into_iter().map(|part| tl!(part).to_string())),
                None => entry,
            }
        })
        .collect()
}

/// The least width of the in-place result list, in points: v0.19.1's popup, wide enough for a row's place and
/// shortcut beside its name (#7983). The closed field is narrower (about 130).
const SEARCH_POPUP_MIN_WIDTH: f32 = 350.0;

/// Opens the search where this window shows its field (the title bar, or Immersive's screen bar). `false`
/// when it shows none: Focus hides it, so the Search dialog takes over.
pub(crate) fn open(app: &mut WordApp) -> bool {
    if matches!(crate::chrome::Screen::of(&app.session.view), crate::chrome::Screen::Focus) {
        return false;
    }
    app.chrome.search = true;
    true
}

/// Whether the search is being typed in: Escape closes it, not Full Screen.
pub(crate) fn is_open(app: &WordApp) -> bool {
    app.chrome.search
}

/// Read mode has its own toolbar; in full screen the strip can be hidden.
pub(crate) fn in_strip(app: &WordApp) -> bool {
    app.chrome.integrated_frame && !app.session.view.read_mode && app.screen_mode() == craft::ui::shell::ScreenMode::Standard
}

/// The ribbon button and its replacement in the title bar open the same palette.
pub(crate) fn command() -> CommandRef {
    CommandRef::with_params("ui.dialog", json!({"name": "commands"}))
}

/// Shows Search and returns the space its field or magnifier takes in the bar. When the button is on
/// the ribbon, the centred palette takes no space in the title bar.
pub(super) fn show(app: &mut WordApp, ui: &mut Ui, magnifier: bool) -> Option<egui::Rect> {
    // There in every pass the field runs: the palette opens inside its own `show`, so the entries are there before
    // it knows. They and their index are kept between passes ([`SearchCache`]).
    let kept = app.search_cache.take();
    let suggested: Vec<CommandRef> = crate::dialogs::SEARCH_SUGGESTIONS.iter().map(|id| CommandRef::new(*id)).collect();
    let mut open = app.chrome.search;
    let name = tl!("Search commands and help").to_string();
    let strip = in_strip(app);
    let commands: &WordApp = app;
    let ((rect, out, cache), _) = inspect::record(ui, crate::keytips::search_region(), |ui| {
        let mut rect = None;
        if magnifier {
            let button = IconButton::new(IconId::new("wordcraft.search")).label(name.clone()).tooltip(TooltipSpec::new(name.clone()));
            let button = if strip {
                // The command runs after a click returns focus to the page. For keyboard activation,
                // keep the button a focus stop through the palette's closing pass. The modal still blocks presses.
                with_env(
                    ui,
                    |env| {
                        env.values.set(ModalBackdrop::Clear);
                    },
                    |ui| button.command(command()).show(ui),
                )
            } else {
                let button = button.show(ui);
                if button.response.clicked() {
                    open = true;
                }
                button
            };
            rect = Some(button.response.rect);
        }
        let env = Env::of(ui);
        let view = env.view();
        let cache = SearchCache::for_pass(kept, commands, &view);
        let face = if magnifier || strip { PaletteFace::Dialog } else { PaletteFace::InPlace };
        let out = CommandPalette::new(name.clone(), &cache.entries, &cache.index, Bind::bound(&mut open))
            .popup_min_width(SEARCH_POPUP_MIN_WIDTH)
            .face(face)
            .look(FieldLook::Quiet)
            .placeholder(Label::from(name.clone()))
            .suggested((Label::from(tl!("Suggested").to_string()), suggested))
            .fallback(WordTemplate::new(tl!("Find “{text}” in the document")))
            .show(ui);
        if face == PaletteFace::InPlace {
            rect = Some(out.response.rect);
        }
        (rect, out, cache)
    });
    app.search_cache = Some(cache);
    app.chrome.search = open;
    if let Some(text) = out.fallback {
        crate::dialogs::find_in_navigation_pane(app, ui.ctx(), &text);
    }
    rect
}

#[cfg(test)]
mod tests {
    use crate::{Services, WordApp};

    /// #7983: a search result names the ribbon place of its command.
    #[test]
    fn search_entries_show_the_ribbon_location() {
        let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default());
        let entries = super::help_entries(&app);
        let bold = entries.iter().find(|e| e.command().id == "format.bold").expect("format.bold is searchable");
        assert!(!bold.path().is_empty(), "the entry has a path");
    }
}
