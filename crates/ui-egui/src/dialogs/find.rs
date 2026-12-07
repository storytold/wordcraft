use serde_json::{Value, json};

use crate::WordApp;

/// The commands no search lists: the language-pack commands act on a pack the user picks in
/// Language settings, so a search hit would run them with nothing to act on.
pub(crate) const NOT_IN_SEARCH: [&str; 2] = ["proof.installPack", "proof.removePack"];

/// What Search lists before anything is typed: common commands (#819).
pub(crate) const SEARCH_SUGGESTIONS: [&str; 3] = ["review.spelling", "review.wordCount", "file.print"];

/// Search's "Find … in the document": the Navigation pane opens on its results for `text`.
pub(crate) fn find_in_navigation_pane(app: &mut WordApp, ctx: &egui::Context, text: &str) {
    let qid = app.window_id("nav_query");
    app.nav_query = text.to_string();
    ctx.data_mut(|d| d.insert_temp(qid, text.to_string()));
    app.ui.nav_tab = "results".into();
    let _ = app.run("view.navigationPane", json!({"value": true}));
    if !text.is_empty() {
        let _ = app.run("edit.find", json!({"text": text, "format": null}));
        app.nav_results_gen = Some(app.session.find.results_gen);
    } else {
        app.session.find.clear_results();
        app.nav_results_gen = None;
    }
}

/// Go To's page box as `edit.goto` params: empty steps one page on, `+n` / `-n` move from the
/// current page, a number is that page. `None` for anything else.
pub(super) fn goto_page(text: &str) -> Option<Value> {
    let t = text.trim().replace('\u{2212}', "-");
    if t.is_empty() {
        return Some(json!({"pageBy": 1}));
    }
    if let Some(rest) = t.strip_prefix('+') {
        return rest.parse::<i64>().ok().filter(|n| *n >= 0).map(|n| json!({"pageBy": n}));
    }
    if t.starts_with('-') {
        return t.parse::<i64>().ok().map(|n| json!({"pageBy": n}));
    }
    t.parse::<u64>().ok().filter(|n| *n >= 1).map(|n| json!({"page": n}))
}

#[cfg(test)]
mod tests {
    use wordcraft_engine::Session;

    use super::*;
    use crate::Services;

    /// Search's "Find … in the document" is a UI search: a formatting filter set over MCP does not limit it.
    #[test]
    fn find_in_navigation_pane_ignores_a_format_filter_set_over_mcp() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("plain words")), Services::default());
        app.run("edit.find", json!({"text": "", "format": {"bold": true}})).unwrap();
        find_in_navigation_pane(&mut app, &egui::Context::default(), "plain");
        assert!(app.session.find.format.is_none());
        assert_eq!(app.session.find.results.len(), 1);
    }
}
