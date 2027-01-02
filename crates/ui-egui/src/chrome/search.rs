//! Command search: a magnifier opening a `CommandPalette` over the registry's commands.

use std::sync::Arc;

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Props as _, Show as _, TooltipSpec};
use craft::ui::menu::search::{HelpEntry, SearchIndex, SearchWords, Synonyms};
use craft::ui::patterns::panels::{CommandPalette, PaletteFace};
use craft::ui::runtime::env::{Env, EnvView, Label, WordTemplate};
use craft::ui::runtime::inspect;
use craft::ui::style::GlyphRole;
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

/// Opens the launcher from the title bar or Immersive's screen bar. In Focus both are hidden,
/// so the dialog host takes over.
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

/// KeyTips badge the magnifier. The palette opens over the page at every window width.
pub(super) fn show(app: &mut WordApp, ui: &mut Ui) -> egui::Rect {
    let kept = app.search_cache.take();
    let suggested: Vec<CommandRef> = crate::dialogs::SEARCH_SUGGESTIONS.iter().map(|id| CommandRef::new(*id)).collect();
    let mut open = app.chrome.search;
    let name = tl!("Search commands and help").to_string();
    let commands: &WordApp = app;
    let ((rect, out, cache), _) = inspect::record(ui, crate::keytips::search_region(), |ui| {
        let search = CommandRef::with_params("ui.dialog", json!({"name": "commands"}));
        let button = IconButton::command(IconId::new("wordcraft.search"), search)
            .glyphs(GlyphRole::Tool)
            .label(name.clone())
            .tooltip(TooltipSpec::new(name.clone()))
            .show(ui);
        let env = Env::of(ui);
        let view = env.view();
        let cache = SearchCache::for_pass(kept, commands, &view);
        let out = CommandPalette::new(name.clone(), &cache.entries, &cache.index, Bind::bound(&mut open))
            .face(PaletteFace::Dialog)
            .placeholder(Label::from(name))
            .suggested((Label::from(tl!("Suggested").to_string()), suggested))
            .fallback(WordTemplate::new(tl!("Find “{text}” in the document")))
            .show(ui);
        (button.response.rect, out, cache)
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
