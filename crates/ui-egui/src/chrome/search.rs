//! Command search: a `CommandPalette` in its in-place face, over the registry's commands.

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Props as _, Show as _, TooltipSpec};
use craft::ui::menu::search::{HelpEntry, SearchIndex, SearchWords, Synonyms};
use craft::ui::patterns::panels::{CommandPalette, PaletteFace};
use craft::ui::runtime::env::{Env, Label, WordTemplate};
use craft::ui::runtime::inspect;
use egui::Ui;
use serde_json::json;

use crate::WordApp;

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
            let command =
                if c.id == "view.paperColor" { CommandRef::with_params("file.options", json!({"pane": "general"})) } else { CommandRef::new(c.id) };
            let entry = HelpEntry::new(command, tl!(c.label).to_string()).with_english(c.label.to_string());
            match crate::app::command_board::location_path(c.location) {
                Some(path) => entry.with_path(path.into_iter().map(|part| tl!(part).to_string())),
                None => entry,
            }
        })
        .collect()
}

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

/// Cached command search entries and index so title-bar frames do not rebuild and stem every registry command
/// on every pass or window resize.
pub(crate) struct SearchCache {
    pub(crate) registry_ptr: usize,
    pub(crate) lang: String,
    pub(crate) builds: u64,
    entries: Vec<HelpEntry>,
    index: SearchIndex,
}

/// Shows the search field, and its results while it is open, as the inspected region the keytips badge; returns the
/// rect it took. `compact` (a narrow window, #5886) shows the magnifier alone, and the search opens as a box over
/// the window, since the bar has no room for the field.
pub(super) fn show(app: &mut WordApp, ui: &mut Ui, compact: bool) -> egui::Rect {
    let registry_ptr = std::sync::Arc::as_ptr(&app.session.registry) as usize;
    let lang = app.ui.language.clone();
    let cache_valid = app.chrome.search_cache.as_ref().is_some_and(|c| c.registry_ptr == registry_ptr && c.lang == lang);
    if !cache_valid {
        let entries = help_entries(app);
        let env = Env::of(ui);
        let view = env.view();
        let index = SearchIndex::new(&view, &entries, &Synonyms::of(&view.words::<SearchWords>()));
        let builds = app.chrome.search_cache.as_ref().map_or(0, |c| c.builds) + 1;
        app.chrome.search_cache = Some(SearchCache { registry_ptr, lang, builds, entries, index });
    }
    let suggested: Vec<CommandRef> = crate::dialogs::SEARCH_SUGGESTIONS.iter().map(|id| CommandRef::new(*id)).collect();
    let mut open = app.chrome.search;
    let name = tl!("Search commands and help").to_string();
    let Some(cache) = app.chrome.search_cache.as_ref() else {
        return egui::Rect::NOTHING;
    };
    let (entries, index) = (cache.entries.as_slice(), &cache.index);
    let ((rect, out), _) = inspect::record(ui, crate::keytips::search_region(), |ui| {
        let mut rect = None;
        if compact {
            let button = IconButton::new(IconId::new("wordcraft.search")).label(name.clone()).tooltip(TooltipSpec::new(name.clone())).show(ui);
            if button.response.clicked() {
                open = true;
            }
            rect = Some(button.response.rect);
        }
        let out = CommandPalette::new(name.clone(), entries, index, Bind::bound(&mut open))
            .face(if compact { PaletteFace::Dialog } else { PaletteFace::InPlace })
            .placeholder(Label::from(name.clone()))
            .suggested((Label::from(tl!("Suggested").to_string()), suggested))
            .fallback(WordTemplate::new(tl!("Find “{text}” in the document")))
            .show(ui);
        (rect.unwrap_or(out.response.rect), out)
    });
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
