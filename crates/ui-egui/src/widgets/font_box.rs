//! The font box: Word's plain font picker over the app's catalog and its one recent-fonts list.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use craft::font_manager::Catalog;
use craft::font_manager::picker::{FontPicker, FontPickerKind, FontPickerOutput, FontPickerSettings, MissingAdvice};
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
        Some(face) => face
            .legacy_family
            .as_ref()
            .filter(|name| !name.eq_ignore_ascii_case(&face.family))
            .cloned()
            .unwrap_or_else(|| wordcraft_fonts::legacy_family(&face.family, &face.style)),
        None => wordcraft_fonts::legacy_family(family, style),
    }
}

/// A face such as Inter Bold has the same stored family as Inter Regular. The other
/// weights carry their weight in the family name, so SemiBold must not also turn on Bold.
pub(crate) fn face_emphasis(out: &FontPickerOutput) -> Option<(bool, bool)> {
    use craft::font_manager::craft_font_catalog::{style_italic, style_weight};
    let style = wordcraft_fonts::base_style(out.picked_style.as_deref()?);
    Some((style_weight(style) == 700.0, style_italic(style)))
}

/// A typed family or a wheel step has no picked style and keeps the current emphasis.
pub(crate) fn picked_font_params(out: &FontPickerOutput) -> Option<serde_json::Value> {
    let name = out.picked.as_ref()?;
    Some(match face_emphasis(out) {
        Some((bold, italic)) => json!({"name": name, "bold": bold, "italic": italic}),
        None => json!({"name": name}),
    })
}

/// The picker also reports the first face for a family-row click. Only an explicit
/// style row previews that style. Remember the lead across the press and release.
pub(crate) fn distinguish_family_pick(out: &mut FontPickerOutput, catalog: &Catalog) {
    use craft::behavior::Preview;
    let response = &out.edit.response;
    let id = response.id.with("font_style_lead");
    let lead = response.ctx.data_mut(|data| {
        let previous = data.get_temp::<(String, String)>(id);
        if let Preview::Shows(family) = &out.preview
            && let Some(style) = &out.preview_style
        {
            data.insert_temp(id, (family.clone(), style.clone()));
        } else if out.picked.is_some() || !matches!(out.preview, Preview::Unchanged) {
            data.remove::<(String, String)>(id);
        }
        previous
    });
    let (Some(family), Some(style)) = (&out.picked, &out.picked_style) else { return };
    if out.preview_style.as_ref() == Some(style) || lead.as_ref().is_some_and(|(f, s)| f == family && s == style) {
        return;
    }
    let faces = catalog.styles(family);
    let first = faces.iter().find(|face| !face.is_hidden()).or_else(|| faces.first());
    if first.is_some_and(|face| face.style == *style) {
        out.picked_style = None;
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
    let catalog = app.font_catalog();
    // PLAN: assumed `UiState::font_picker: FontPickerSettings`, replacing `recent_fonts` (app-hub).
    let mut out = font_picker(label, family, &catalog, Bind::bound(&mut app.ui.font_picker), &rows, warning.as_deref()).show(ui);
    distinguish_family_pick(&mut out, &catalog);
    // The family binding may be a given value, which cannot be written; the pick carries the named face.
    name_picked_face(&mut out, &mut String::new(), &catalog);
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
