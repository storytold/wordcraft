//! The font box: Word's plain font picker over the app's catalog and its one recent-fonts list.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use craft::font_manager::Catalog;
use craft::font_manager::picker::{FontPicker, FontPickerKind, FontPickerOutput, FontPickerSettings, HostFontGroup, MissingAdvice};
use craft::ui::contract::{Bind, Show as _};
use craft::ui::runtime::env::Label;
use egui::Ui;
use serde_json::json;

use crate::WordApp;

/// A catalog a dialog form holds; forms compare equal when they hold the same catalog.
#[derive(Clone, Default)]
pub(crate) struct CatalogRef(pub Option<Arc<Catalog>>);

impl std::fmt::Debug for CatalogRef {
    /// The catalog itself is large and has no `Debug`: forms only need to say whether they hold one.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CatalogRef").field(&self.0.is_some()).finish()
    }
}

impl PartialEq for CatalogRef {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl CatalogRef {
    /// The catalog, when one is held.
    pub(crate) fn get(&self) -> Option<&Arc<Catalog>> {
        self.0.as_ref()
    }
}

/// The action rows after the font families, in the order `FontPickerOutput::action` indexes them:
/// Add Font…, and in the browser Load System Installed Fonts….
fn actions() -> Arc<Vec<Label>> {
    static CACHE: OnceLock<Mutex<Option<(&'static str, Arc<Vec<Label>>)>>> = OnceLock::new();
    let lang = crate::i18n::current().code();
    let cell = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((cached_lang, rows)) = guard.as_ref()
        && *cached_lang == lang
    {
        return Arc::clone(rows);
    }
    let add = Label::from(tl!("Add Font…").to_string());
    let load = cfg!(target_arch = "wasm32").then(|| Label::from(tl!("Load System Installed Fonts…").to_string()));
    let rows = Arc::new(std::iter::once(add).chain(load).collect());
    *guard = Some((lang, Arc::clone(&rows)));
    rows
}

/// The command an action row runs.
fn action_command(index: usize) -> Option<&'static str> {
    match index {
        0 => Some("font.add"),
        #[cfg(target_arch = "wasm32")]
        1 => Some("font.loadSystem"),
        _ => None,
    }
}

/// One font box configuration: Word's plain list of recent fonts, the `actions` rows and all fonts,
/// with the note for a shown font that is not installed (`shown_as` names the face drawn instead).
pub fn font_picker<'a>(
    label: impl Into<Label>,
    family: Bind<'a, String>,
    catalog: &'a Arc<Catalog>,
    settings: Bind<'a, FontPickerSettings>,
    actions: &'a [Label],
    shown_as: Option<&'a str>,
) -> FontPicker<'a> {
    let picker = FontPicker::new(label, family, catalog).kind(FontPickerKind::Plain).settings(settings).actions(actions);
    let picker = if actions.is_empty() { picker } else { picker.advice(MissingAdvice::AddFont) };
    match shown_as {
        Some(face) => picker.shown_as(face),
        None => picker,
    }
}

/// The font name a pick of `family`'s `style` row writes into a run, as Word names a face: the
/// face's own legacy family name (name ID 1: "Inter Medium" in the family "Inter"), else the
/// family plus the style's words other than Regular, Bold and Italic ("Avenir" + "Light" →
/// "Avenir Light"). Bold and italic stay styles within the family, so "Bold" names the family.
pub(crate) fn picked_face_name(catalog: &Catalog, family: &str, style: &str) -> String {
    let faces = catalog.styles(family);
    match faces.iter().find(|f| f.style.eq_ignore_ascii_case(style)) {
        Some(face) => face.legacy_family.clone().unwrap_or_else(|| wordcraft_fonts::legacy_family(&face.family, &face.style)),
        None => wordcraft_fonts::legacy_family(family, style),
    }
}

/// A pick from an expanded family's style rows commits the family alone: name the picked face
/// instead ([`picked_face_name`]), in `family` and in the output's pick, so Light sets the light
/// face rather than the family's regular one (#8340).
pub(crate) fn name_picked_face(out: &mut FontPickerOutput, family: &mut String, catalog: &Catalog) {
    let (Some(picked), Some(style)) = (out.picked.as_deref(), out.picked_style.as_deref()) else { return };
    let name = picked_face_name(catalog, picked, style);
    family.clone_from(&name);
    out.picked = Some(name);
}

/// The ribbon's and mini toolbar's font box over `family`. Add Font… and Load System Installed
/// Fonts… run their commands here; the output carries the pick and its hover preview.
pub fn font_box(ui: &mut Ui, app: &mut WordApp, label: impl Into<Label>, family: Bind<'_, String>) -> FontPickerOutput {
    let warning = family.value().and_then(|family| app.font_box_warning(family));
    let rows = actions();
    let offered = &app.services.font_box_families;
    let out = if offered.is_empty() {
        let catalog = app.font_catalog();
        let mut out = font_picker(label, family, &catalog, Bind::bound(&mut app.ui.font_picker), &rows, warning.as_deref()).show(ui);
        // The family binding may be a given value, which cannot be written; the pick carries the named face.
        name_picked_face(&mut out, &mut String::new(), &catalog);
        out
    } else {
        // An empty, ready catalog keeps local families and unrelated recent picks out of the list.
        // Only this picker uses it. The document still draws with the real fonts and substitutes.
        static EMPTY: OnceLock<Arc<Catalog>> = OnceLock::new();
        let catalog = EMPTY.get_or_init(|| {
            let catalog = Catalog::of_files(Vec::new());
            catalog.rescan();
            Arc::new(catalog)
        });
        let groups = [HostFontGroup::new(Some(Label::from(tl!("Host fonts").to_string())), offered)];
        let current = family.value().and_then(|name| offered.iter().find(|row| row.key == *name));
        let picker = font_picker(label, family, catalog, Bind::bound(&mut app.ui.font_picker), &rows, warning.as_deref()).host(&groups);
        let picker = if let Some(row) = current { picker.current_host(row.key.clone()) } else { picker };
        let mut out = picker.show(ui);
        if let Some(name) = out.host_picked.take() {
            out.picked = Some(name);
        }
        out
    };
    if let Some(command) = out.action.and_then(action_command) {
        let _ = app.run(command, json!({}));
    }
    out
}

impl WordApp {
    /// The font catalog every font box lists: the process's one catalog (or an isolated test
    /// catalog when set).
    pub(crate) fn font_catalog(&self) -> Arc<Catalog> {
        #[cfg(test)]
        if let Some(catalog) = &self.font_catalog {
            return Arc::clone(catalog);
        }
        Arc::clone(Catalog::global())
    }

    /// The font pickers' remembered state: stars and the one recent-fonts list.
    pub(crate) fn font_picker_settings(&self) -> FontPickerSettings {
        self.ui.font_picker.clone()
    }

    /// Stores the font pickers' remembered state a dialog's picker changed.
    pub(crate) fn set_font_picker_settings(&mut self, settings: FontPickerSettings) {
        self.ui.font_picker = settings;
    }
}
