//! Layout › Size › Manage Paper Sizes. Saving a size never resizes the open page.
use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::DialogId;
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::text::{NumberField, TextField};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_engine::cmd::page::{MAX_PAGE_SIDE, MIN_PAGE_SIDE, sect};

use super::host::{Asks, WordForm, labelled, open_form};
use crate::{WordApp, prefs::PaperPreset};

const COMMAND: &str = "ui.paperPresets";

/// Match the complete original, so a stale dialog cannot change a different preset after a merge.
pub(crate) fn command(app: &mut WordApp, params: &Value) -> Result<Value, String> {
    let parse = |v: &Value| serde_json::from_value::<PaperPreset>(v.clone()).map_err(|e| e.to_string());
    let sizes = &mut app.ui.paper_presets;
    let find = |v: &Value| {
        let old = parse(v)?;
        sizes.iter().position(|p| *p == old).ok_or_else(|| tl!("This paper size has changed or was removed.").to_string())
    };
    if params == &json!({}) {
        return Ok(json!(sizes));
    }
    let before = sizes.clone();
    match (params.get("save"), params.get("original"), params.get("remove")) {
        (Some(value), original, None) => {
            let at = original.map(find).transpose()?;
            let mut size = parse(value)?;
            size.name = size.name.trim().to_owned();
            if !size.valid() {
                return Err(tl!("Enter a valid paper size and a name different from the built-in sizes.").into());
            }
            if sizes.iter().enumerate().any(|(i, p)| Some(i) != at && p.name.to_lowercase() == size.name.to_lowercase()) {
                return Err(tl!("A paper size with this name already exists.").into());
            }
            if let Some(i) = at {
                sizes[i] = size;
            } else {
                sizes.push(size);
            }
        }
        (None, None, Some(value)) => {
            let i = find(value)?;
            sizes.remove(i);
        }
        _ => return Err("expected save with optional original, or remove".into()),
    }
    if let Some(Err(e)) = app.flush_prefs() {
        app.ui.paper_presets = before;
        return Err(e);
    }
    Ok(json!(app.ui.paper_presets))
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct PresetForm {
    name: String,
    width: Option<f64>,
    height: Option<f64>,
    original: Option<PaperPreset>,
    #[serde(skip)]
    sizes: Vec<PaperPreset>,
    #[serde(skip)]
    unit: wordcraft_geom::Unit,
    #[serde(skip)]
    current: (f32, f32),
}

impl PresetForm {
    fn choose(&mut self, original: Option<PaperPreset>) {
        let (w, h) = original.as_ref().map_or(self.current, |s| (s.width, s.height));
        self.name = original.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        self.width = Some(w.into());
        self.height = Some(h.into());
        self.original = original;
    }
}

impl WordForm for PresetForm {
    fn key(&self) -> &'static str {
        "paperPresets"
    }
    fn title(&self) -> Label {
        Label::from(tl!("Manage Paper Sizes"))
    }
    fn ok_label(&self) -> Option<Label> {
        Some(Label::from(tl!("Save")))
    }

    fn prepare(&mut self, app: &WordApp) {
        let page = sect(&app.session);
        self.current = (page.page_w, page.page_h);
        self.unit = app.session.units();
        self.sizes.clone_from(&app.ui.paper_presets);
    }

    fn body(&mut self, ui: &mut egui::Ui, _: &mut FormCx<'_, '_>, _: &mut Vec<Asks>) -> bool {
        let mut rows = vec![Label::from(tl!("New paper size"))];
        rows.extend(self.sizes.iter().map(|p| Label::from(p.name.clone())));
        let at = match &self.original {
            None => Some(0),
            Some(old) => self.sizes.iter().position(|p| p == old).map(|i| i + 1),
        };
        if let Some(i) = crate::dialogs_insert::select_index(ui, &Label::from(tl!("Preset:")), &rows, at)
            && Some(i) != at
        {
            self.choose(i.checked_sub(1).and_then(|i| self.sizes.get(i)).cloned());
        }
        labelled(ui, tl!("Name:"), |label, ui| TextField::new(label, Bind::bound(&mut self.name)).limit(Some(64)).show(ui));
        for (caption, side) in [(tl!("Width:"), &mut self.width), (tl!("Height:"), &mut self.height)] {
            labelled(ui, caption, |label, ui| {
                NumberField::length(label, Bind::bound(side), crate::options::lengths(self.unit))
                    .range(f64::from(MIN_PAGE_SIDE)..=f64::from(MAX_PAGE_SIDE))
                    .show(ui)
            });
        }
        !self.name.trim().is_empty() && self.width.is_some() && self.height.is_some()
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let mut params = json!({"save":{"name":self.name,"width":self.width,"height":self.height}});
        if let Some(old) = &self.original {
            params["original"] = json!(old);
        }
        vec![(COMMAND.into(), params)]
    }

    fn extra_buttons(&self) -> Vec<FooterButton> {
        if self.original.is_some() { vec![FooterButton::new(tl!("Remove"), DialogRole::Destructive)] } else { Vec::new() }
    }

    fn extra(&mut self, _: usize) -> Vec<(String, Value)> {
        vec![(COMMAND.into(), json!({"remove":self.original}))]
    }
}

pub(super) fn open(app: &mut WordApp, parent: Option<DialogId>) -> DialogId {
    let mut form = PresetForm::default();
    form.prepare(app);
    form.choose(None);
    open_form(app, parent, form)
}
