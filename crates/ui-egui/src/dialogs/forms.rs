use super::{Value, WordApp};
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::json;

use craft::behavior::{Mixed, Selection, keyed};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, Politeness, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::DialogId;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::Stack;
use craft::ui::list::{List, ListRow};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, Label, LengthUnits, UnitKind};
use craft::ui::sections::Section;
use craft::ui::style::TypeRole;
use craft::ui::text::{NumberField, TextField};

use super::host::{Asks, WordForm, captioned, labelled, open_form};

/// Opens the form dialog `name` when it is one of this file's: Table Properties (only with a table selection) or Custom
/// Properties.
pub(crate) fn open(app: &mut WordApp, name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    match name {
        "tableProperties" => {
            let form = TableProperties::read(app)?;
            Some(open_form(app, parent, form))
        }
        "customProperties" => Some(open_form(app, parent, CustomPropertiesForm::read(app))),
        _ => None,
    }
}

/// A muted caption under the rows.
fn note(ui: &mut Ui, text: String) {
    Text::new(Label::from(text)).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
}

/// A check box over `value`; `enabled` off greys it.
fn flag(ui: &mut Ui, id: &'static str, label: String, value: &mut bool, enabled: bool) {
    let shown = Checkbox::new(Bind::given(*value)).label(Label::from(label)).id_salt(id).enabled(enabled).show(ui);
    if let Some(on) = shown.value().cloned() {
        *value = on;
    }
}

/// A radio group choosing one of `options` (key, label) into `value`.
fn choose(ui: &mut Ui, id: &'static str, label: String, value: &mut String, options: &[(&str, String)]) {
    let chosen = captioned(ui, Label::from(label), |name, ui| {
        RadioGroup::new(name, Bind::given(value.clone())).id_salt(id).show(ui, |ui, _| {
            Stack::new().show(ui, |ui, _| {
                for (key, text) in options {
                    Radio::new((*key).to_string()).label(Label::from(text.clone())).show(ui);
                }
            });
        })
    });
    if let Some(next) = chosen.and_then(|c| c.output.value().cloned()) {
        *value = next;
    }
}

/// The Custom tab of File › Info › Properties › Advanced Properties (#2982): the document's
/// custom properties, edited as a working copy. OK sends the whole difference from what the
/// dialog opened with as one undoable `file.properties` step (marking the document changed and
/// refreshing File › Info); Cancel sends nothing. Text properties only for now: Word's
/// number/date/yes-no types aren't offered, and a property of another type keeps its stored
/// form — the dialog lists it but refuses to change it (Delete still removes one outright).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomPropertiesForm {
    /// The working copy, in document order.
    pub props: Vec<wordcraft_doc::CustomProp>,
    /// What the document held when the dialog opened; OK sends only what differs.
    start: Vec<wordcraft_doc::CustomProp>,
    /// The row the list selection is on.
    pub selected: usize,
    /// The name/value boxes under the list.
    pub name: String,
    pub value: String,
    /// The last error to show under the form (a refused name, a failed command).
    pub message: String,
}

impl CustomPropertiesForm {
    pub(crate) fn read(app: &WordApp) -> Self {
        let props = app.session.doc.custom_props.clone();
        let mut form = Self { props: props.clone(), start: props, selected: 0, name: String::new(), value: String::new(), message: String::new() };
        // The first row is highlighted, so its fields are ready to modify, as in Word.
        form.select(0);
        form
    }

    /// Clicking a row: it fills the name and value boxes, as in Word.
    pub(crate) fn select(&mut self, i: usize) {
        self.selected = i;
        self.message.clear();
        match self.props.get(i) {
            Some(p) => {
                self.name = p.name.clone();
                self.value = p.value.clone();
            }
            None => {
                self.name.clear();
                self.value.clear();
            }
        }
    }

    /// The typed name and value, validated against the engine's own limits
    /// (`file.properties`, which refuses them the same way).
    fn form(&self) -> Result<(String, String), String> {
        let max_name = wordcraft_engine::cmd::file::MAX_CUSTOM_NAME;
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > max_name {
            return Err(crate::i18n::fmt(tl!("Property names are 1–{max} characters."), &[("max", &max_name.to_string())]));
        }
        if self.value.len() > wordcraft_engine::cmd::file::MAX_CUSTOM_VALUE {
            let max = wordcraft_engine::cmd::file::MAX_CUSTOM_VALUE;
            return Err(crate::i18n::fmt(tl!("Property values are at most {max} bytes."), &[("max", &max.to_string())]));
        }
        Ok((name.to_string(), self.value.clone()))
    }

    /// Add: the typed name and value join the list, replacing a property of the same name
    /// (names compare case-insensitively, as in Word and the engine).
    pub(crate) fn add(&mut self) {
        match self.form() {
            Ok((name, value)) => {
                self.message.clear();
                match self.props.iter().position(|p| p.name.eq_ignore_ascii_case(&name)) {
                    Some(i) if self.props[i].kind != "lpwstr" => {
                        self.message = tl!("Only text properties can be changed.").to_string();
                    }
                    Some(i) => {
                        self.props[i].value = value;
                        self.selected = i;
                    }
                    None => {
                        self.props.push(wordcraft_doc::CustomProp { name, kind: "lpwstr".into(), value, ..Default::default() });
                        self.selected = self.props.len().saturating_sub(1);
                    }
                }
            }
            Err(m) => self.message = m,
        }
    }

    /// Modify: the selected property takes the typed name and value; a different name moves it
    /// there (replacing a property already of that name). A refused form keeps the list as it
    /// was.
    pub(crate) fn modify(&mut self) {
        let Some(old) = self.props.get(self.selected).cloned() else {
            self.message = tl!("Select a property to change.").to_string();
            return;
        };
        if old.kind != "lpwstr" {
            self.message = tl!("Only text properties can be changed.").to_string();
            return;
        }
        let (name, value) = match self.form() {
            Ok(f) => f,
            Err(m) => {
                self.message = m;
                return;
            }
        };
        if self.props.iter().enumerate().any(|(i, p)| i != self.selected && p.kind != "lpwstr" && p.name.eq_ignore_ascii_case(&name)) {
            self.message = tl!("Only text properties can be changed.").to_string();
            return;
        }
        self.message.clear();
        self.props.remove(self.selected);
        match self.props.iter().position(|p| p.name.eq_ignore_ascii_case(&name)) {
            Some(i) => {
                self.props[i].value = value;
                self.props[i].link_target = old.link_target;
                self.selected = i;
            }
            None => {
                let i = self.selected.min(self.props.len());
                self.props.insert(i, wordcraft_doc::CustomProp { name, value, ..old });
                self.selected = i;
            }
        }
    }

    /// Delete: the selected property leaves the list.
    pub(crate) fn delete(&mut self) {
        if self.selected < self.props.len() {
            self.props.remove(self.selected);
            self.select(self.selected.min(self.props.len().saturating_sub(1)));
        }
    }

    /// The one `file.properties` call OK makes: a property gone since the dialog opened is
    /// null, one added or changed carries its value and any bookmark target. Untouched properties aren't sent, so one of
    /// another type (Zotero's raw XML, a number) keeps its stored form. A rename that only
    /// changes case sends the old spelling as null too, so the stored spelling follows it.
    pub(crate) fn params(&self) -> Value {
        let mut custom = serde_json::Map::new();
        for p in &self.start {
            match self.props.iter().find(|q| q.name.eq_ignore_ascii_case(&p.name)) {
                Some(q) if q.name == p.name => {}
                _ => {
                    custom.insert(p.name.clone(), Value::Null);
                }
            }
        }
        for p in &self.props {
            let changed = self
                .start
                .iter()
                .find(|q| q.name.eq_ignore_ascii_case(&p.name))
                .is_none_or(|was| was.name != p.name || was.value != p.value || was.link_target != p.link_target);
            if changed {
                // A rename removes the old property before creating the new one. Carry its
                // target too, including an explicit unlink when replacing a linked property.
                let linked = p.link_target.is_some() || self.start.iter().any(|q| q.name.eq_ignore_ascii_case(&p.name) && q.link_target.is_some());
                let value = if linked { json!({"value": p.value, "linkTarget": p.link_target}) } else { json!(p.value) };
                custom.insert(p.name.clone(), value);
            }
        }
        json!({"custom": custom})
    }
}

impl WordForm for CustomPropertiesForm {
    fn key(&self) -> &'static str {
        "customProperties"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Custom Properties").to_string())
    }

    fn body(&mut self, ui: &mut Ui, cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        let _ = (cx, asks);
        let rows: Vec<String> = self.props.iter().map(|p| format!("{} = {}", p.name, p.value)).collect();
        let positions: Vec<usize> = (0..rows.len()).collect();
        let mut selection = if self.selected < rows.len() { Selection::single(self.selected) } else { Selection::default() };
        if rows.is_empty() {
            // lean: craft's `List` measures its `.empty()` text shorter than it draws it, so the dialog is a row short and
            // its footer is drawn over the last row (#7982). Show the text ourselves; drop this once craft-libs fixes
            // `List`. The same latent overlap may hit the other `.empty()` users: bookmarks.rs:112/268, macros.rs:71,
            // dialogs_refs/cross_ref.rs:165, dialogs_refs/sources.rs:311 and dialogs_review.rs:423.
            Text::new(Label::from(tl!("This document has no custom properties.").to_string())).shade(Shade::Muted).show(ui);
        } else {
            List::new(Label::from(tl!("Properties").to_string()))
                .id_salt("props")
                .max_rows(6)
                .select(SelectMode::Single)
                .allow_empty(true)
                .selection(Bind::bound(&mut selection))
                .show_items(ui, &keyed(&positions, |at| *at), &mut |at, _| ListRow::new(rows.get(*at).cloned().unwrap_or_default()));
        }
        if let Some(at) = selection.items.first().copied()
            && at != self.selected
        {
            self.select(at);
        }
        let has_row = self.selected < self.props.len();
        Stack::new().show(ui, |ui, _| {
            if Button::new(Label::from(tl!("Add").to_string())).id_salt("add").show(ui).clicked() {
                self.add();
            }
            if Button::new(Label::from(tl!("Modify").to_string())).id_salt("modify").enabled(has_row).show(ui).clicked() {
                self.modify();
            }
            if Button::new(Label::from(tl!("Delete").to_string())).id_salt("delete").enabled(has_row).show(ui).clicked() {
                self.delete();
            }
        });
        let typed = labelled(ui, Label::from(tl!("Name:").to_string()), |name, ui| {
            TextField::new(name, Bind::given(self.name.clone())).id_salt("name").limit(wordcraft_engine::cmd::file::MAX_CUSTOM_NAME).show(ui)
        });
        if let Some(text) = typed.and_then(|out| out.value().cloned()) {
            self.name = text;
        }
        let typed = labelled(ui, Label::from(tl!("Value:").to_string()), |name, ui| {
            TextField::new(name, Bind::given(self.value.clone())).id_salt("value").show(ui)
        });
        if let Some(text) = typed.and_then(|out| out.value().cloned()) {
            self.value = text;
        }
        if !self.message.is_empty() {
            // A refusal is announced to a screen reader as it appears (an Alert node).
            Notice::new(Tone::Bad, Label::from(self.message.clone())).layout(NoticeLayout::Inline).announce(Politeness::Assertive).show(ui);
        }
        note(ui, tl!("Text properties only: Word's number, date and yes-no types aren't offered.").to_string());
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        if self.props == self.start { Vec::new() } else { vec![("file.properties".to_string(), self.params())] }
    }
}

/// The Table Properties dialog's fields. Lengths are in points (the length fields show them in the interface unit);
/// the preferred table width may instead be a percentage of the text column.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TableForm {
    pub width_on: bool,
    /// The preferred width: points, or a percentage of the text column when `width_unit` is `"percent"`.
    pub width: f32,
    /// `"length"` (the interface unit) or `"percent"` (1-100): what `width` counts.
    pub width_unit: String,
    /// `left`, `center` or `right`.
    pub align: String,
    pub indent: f32,
    /// Text wrapping: `none` or `around`.
    pub wrapping: String,
    /// Whether text wrapping can be changed (only top-level tables in the body text).
    pub can_wrap: bool,
    /// Table direction: right to left (`w:bidiVisual`).
    pub rtl: bool,
    pub row_height_on: bool,
    pub row_height: f32,
    pub row_exact: bool,
    pub allow_break: bool,
    pub header_row: bool,
    /// The settings the selected rows differ in (`allowBreak`, `headerRow`): shown as neither
    /// on nor off, and left as each row has them unless clicked (#4857).
    pub mixed: std::collections::BTreeSet<String>,
    pub column_width: f32,
    pub cell_width_on: bool,
    pub cell_width: f32,
    /// `top`, `center` or `bottom`.
    pub valign: String,
    /// The interface unit the length fields show, set when the dialog opens; not part of the dialog's values.
    #[serde(skip)]
    unit: Option<wordcraft_geom::Unit>,
    /// The width in points of the column the table is laid in, to convert the preferred width between units.
    #[serde(skip)]
    pub(crate) text_width: f32,
}

impl TableForm {
    /// The caret's table, row, column and cell as the dialog shows them; a row check box the
    /// selected rows differ in is mixed.
    pub fn read(app: &WordApp) -> Option<TableForm> {
        use wordcraft_doc::props::{Align, HeightRule, VAlign};
        let s = &app.session;
        let (tp, r, c) = s.sel.focus.path.cell()?;
        let t = s.doc.table(s.sel.focus.story, &tp)?;
        let row = t.rows.get(r).map(|x| x.props.clone()).unwrap_or_default();
        let mut rows: Vec<usize> = wordcraft_engine::cmd::table::selected_cells(s).into_iter().map(|(r, _)| r).collect();
        rows.sort_unstable();
        rows.dedup();
        let selected: Vec<&wordcraft_doc::props::RowProps> = rows.iter().filter_map(|&i| t.rows.get(i)).map(|x| &x.props).collect();
        let differ = |f: fn(&wordcraft_doc::props::RowProps) -> bool| selected.iter().any(|p| f(p) != f(&row));
        let mixed = [("allowBreak", differ(|p| p.cant_split)), ("headerRow", differ(|p| p.header))]
            .into_iter()
            .filter(|(_, d)| *d)
            .map(|(k, _)| k.to_string())
            .collect();
        let cell = t.rows.get(r).and_then(|x| x.cells.get(c)).map(|x| x.props.clone()).unwrap_or_default();
        let tw = {
            // The table is laid out in a column, so a percentage is of that width, not the whole text area.
            let sect = wordcraft_engine::cmd::page::sect(s);
            sect.column_boxes().first().map_or_else(|| sect.text_width(), |(_, w)| *w)
        };
        let width_pct = t.props.width_pct.filter(|p| *p > 0.0).map(|p| p.min(100.0));
        let width = width_pct.or(t.props.width.filter(|w| *w > 0.0));
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        Some(TableForm {
            width_on: width.is_some(),
            width: fin(width.unwrap_or(tw)),
            width_unit: if width_pct.is_some() { "percent" } else { "length" }.into(),
            align: match t.props.align {
                Some(Align::Center) => "center",
                Some(Align::Right) => "right",
                _ => "left",
            }
            .into(),
            indent: fin(t.props.indent.unwrap_or(0.0)),
            wrapping: if t.props.float.is_some() { "around" } else { "none" }.into(),
            can_wrap: s.sel.focus.story == wordcraft_doc::StoryRef::Body && tp.0.len() == 1,
            rtl: t.props.bidi_visual,
            row_height_on: row.height.is_some() && row.height_rule != HeightRule::Auto,
            row_height: fin(row.height.unwrap_or(18.0)),
            row_exact: row.height_rule == HeightRule::Exact,
            allow_break: !row.cant_split,
            header_row: row.header,
            mixed,
            column_width: fin(t.grid.get(t.grid_col(r, c)).copied().unwrap_or(72.0)),
            cell_width_on: cell.width.is_some(),
            cell_width: fin(cell.width.unwrap_or(72.0)),
            valign: match cell.valign {
                Some(VAlign::Center) => "center",
                Some(VAlign::Bottom) => "bottom",
                _ => "top",
            }
            .into(),
            unit: Some(s.units()),
            text_width: tw,
        })
    }

    /// Changes the preferred width's unit, converting `width` through the column width: 300 points at
    /// a 300-point column is 100%. A width that is zero or not finite converts as 100 points.
    pub fn switch_width_unit(&mut self, unit: &str) {
        let unit = if unit.is_empty() { "length" } else { unit };
        // An empty unit is a length: an old serialized form leaves the field out.
        if self.width_unit.is_empty() {
            self.width_unit = "length".into();
        }
        if unit == self.width_unit {
            return;
        }
        let text_width = if self.text_width.is_finite() && self.text_width > 0.0 { self.text_width } else { 100.0 };
        self.width = if unit == "percent" {
            (100.0 * self.width / text_width).clamp(1.0, 100.0)
        } else {
            (text_width * self.width / 100.0).clamp(7.2, 1584.0)
        };
        self.width_unit = unit.to_owned();
    }

    /// `table.properties` parameters for what differs from `basis` (empty when nothing does).
    pub fn changes(&self, basis: &TableForm) -> Value {
        let moved = |a: f32, b: f32| (a - b).abs() > 1e-4;
        let mut v = serde_json::Map::new();
        // An empty unit is a length: an old serialized form leaves the field out.
        let (self_unit, basis_unit) = (
            if self.width_unit.is_empty() { "length" } else { self.width_unit.as_str() },
            if basis.width_unit.is_empty() { "length" } else { basis.width_unit.as_str() },
        );
        let unit_changed = self_unit != basis_unit;
        if self.width_on != basis.width_on || (self.width_on && (moved(self.width, basis.width) || unit_changed)) {
            if !self.width_on {
                v.insert("width".into(), Value::Null);
            } else if self_unit == "percent" {
                v.insert("widthPct".into(), json!(self.width.clamp(1.0, 100.0)));
            } else {
                v.insert("width".into(), json!(self.width));
            }
        }
        if self.align != basis.align {
            v.insert("align".into(), json!(self.align));
        }
        if self.wrapping != "around" && moved(self.indent, basis.indent) {
            v.insert("indent".into(), json!(self.indent));
        }
        if self.wrapping != basis.wrapping && (self.wrapping == "none" || self.can_wrap) {
            v.insert("wrapping".into(), json!(self.wrapping));
        }
        if self.rtl != basis.rtl {
            v.insert("rtl".into(), json!(self.rtl));
        }
        if self.row_height_on != basis.row_height_on
            || (self.row_height_on && (moved(self.row_height, basis.row_height) || self.row_exact != basis.row_exact))
        {
            v.insert("rowHeight".into(), if self.row_height_on { json!(self.row_height) } else { Value::Null });
            v.insert("rowHeightRule".into(), json!(if self.row_exact { "exact" } else { "atLeast" }));
        }
        // A mixed box sends nothing until clicked; clicked, it sets every selected row.
        let set = |key: &str, on: bool, was: bool| !self.mixed.contains(key) && (basis.mixed.contains(key) || on != was);
        if set("allowBreak", self.allow_break, basis.allow_break) {
            v.insert("allowBreak".into(), json!(self.allow_break));
        }
        if set("headerRow", self.header_row, basis.header_row) {
            v.insert("headerRow".into(), json!(self.header_row));
        }
        if moved(self.column_width, basis.column_width) {
            v.insert("columnWidth".into(), json!(self.column_width));
        }
        if self.cell_width_on != basis.cell_width_on || (self.cell_width_on && moved(self.cell_width, basis.cell_width)) {
            v.insert("cellWidth".into(), if self.cell_width_on { json!(self.cell_width) } else { Value::Null });
        }
        if self.valign != basis.valign {
            v.insert("valign".into(), json!(self.valign));
        }
        Value::Object(v)
    }
}

/// The Table Properties dialog's form: the fields and what they were when it opened.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TableProperties {
    pub form: TableForm,
    basis: TableForm,
}

impl TableProperties {
    /// The form for the caret's table; `None` outside a table.
    pub(crate) fn read(app: &WordApp) -> Option<Self> {
        let form = TableForm::read(app)?;
        Some(Self { basis: form.clone(), form })
    }
}

/// A check box over a setting the selected rows may differ in: mixed while its key is in `mixed`, and a click makes it
/// checked or unchecked and removes the key.
fn mixed_check(ui: &mut Ui, id: &'static str, label: String, key: &str, value: &mut bool, mixed: &mut std::collections::BTreeSet<String>) {
    let mut state = if mixed.contains(key) { Mixed::Mixed } else { Mixed::Same(*value) };
    Checkbox::new(Bind::bound_mixed(&mut state)).label(Label::from(label)).id_salt(id).show(ui);
    if let Mixed::Same(v) = state {
        *value = v;
        mixed.remove(key);
    }
}

/// A length field over points, shown in the interface unit of `units`, within `lo..=hi` points.
fn length(ui: &mut Ui, id: &'static str, label: String, value: &mut f32, (lo, hi): (f32, f32), units: LengthUnits, enabled: bool) {
    let mut points = Some(f64::from(*value));
    labelled(ui, Label::from(label), |name, ui| {
        NumberField::length(name, Bind::bound(&mut points), units).id_salt(id).range(f64::from(lo)..=f64::from(hi)).enabled(enabled).show(ui)
    });
    if let Some(next) = points {
        *value = next as f32;
    }
}

impl WordForm for TableProperties {
    fn key(&self) -> &'static str {
        "tableProperties"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Table Properties").to_string())
    }

    /// Restores what the fields round-trip drops: the interface unit, and the column width a
    /// percentage converts through, so editing one field does not lose them.
    fn prepare(&mut self, app: &WordApp) {
        let s = &app.session;
        self.form.unit = Some(s.units());
        let sect = wordcraft_engine::cmd::page::sect(s);
        self.form.text_width = sect.column_boxes().first().map_or_else(|| sect.text_width(), |(_, w)| *w);
    }

    fn body(&mut self, ui: &mut Ui, cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        let _ = (cx, asks);
        let f = &mut self.form;
        let kind = f.unit.map_or(LengthUnits::new(UnitKind::Points, UnitKind::Points, 96.0), crate::options::lengths);
        let (wide, row, indent) = ((7.2, 1584.0), (1.44, 1584.0), (-792.0, 1584.0));
        Section::fixed(Label::from(tl!("Table").to_string())).id_salt("table").show(ui, |ui, _| {
            flag(ui, "widthOn", tl!("Preferred width").to_string(), &mut f.width_on, true);
            let units = Env::of(ui).units();
            let unit_label = f.unit.map_or_else(|| units.symbol(UnitKind::Points), |u| units.symbol(crate::options::unit_kind(u)));
            let unit_entries = [Entry::new("length".to_string(), unit_label), Entry::new("percent".to_string(), "%".to_string())];
            if f.width_unit.is_empty() {
                f.width_unit = "length".into();
            }
            let picked_unit = labelled(ui, Label::from(tl!("Width in").to_string()), |name, ui| {
                Select::new(name, Bind::given(f.width_unit.clone()), &unit_entries).enabled(f.width_on).show(ui)
            })
            .and_then(|shown| shown.events.committed().cloned());
            if let Some(unit) = picked_unit {
                f.switch_width_unit(&unit);
            }
            if f.width_unit == "percent" {
                let mut percent = Some(f64::from(f.width));
                labelled(ui, Label::from(tl!("Width").to_string()), |name, ui| {
                    NumberField::new(name, Bind::bound(&mut percent))
                        .id_salt("widthPct")
                        .unit_kind(UnitKind::Percent)
                        .range(1.0..=100.0)
                        .enabled(f.width_on)
                        .show(ui);
                });
                if let Some(next) = percent {
                    f.width = next as f32;
                }
            } else {
                length(ui, "width", tl!("Width").to_string(), &mut f.width, wide, kind, f.width_on);
            }
            choose(
                ui,
                "align",
                tl!("Alignment").to_string(),
                &mut f.align,
                &[("left", tl!("Left").to_string()), ("center", tl!("Center").to_string()), ("right", tl!("Right").to_string())],
            );
            length(ui, "indent", tl!("Indent from left").to_string(), &mut f.indent, indent, kind, f.align == "left" && f.wrapping != "around");
            let can_wrap = f.can_wrap;
            let chosen = RadioGroup::new(Label::from(tl!("Text wrapping").to_string()), Bind::given(f.wrapping.clone())).id_salt("wrapping").show(
                ui,
                |ui, _| {
                    Stack::new().show(ui, |ui, _| {
                        Radio::new("none".to_string()).label(Label::from(tl!("None").to_string())).show(ui);
                        Radio::new("around".to_string()).label(Label::from(tl!("Around").to_string())).enabled(can_wrap).show(ui);
                    });
                },
            );
            if let Some(next) = chosen.output.value().cloned() {
                f.wrapping = next;
            }
            let mut dir = if f.rtl { "rtl" } else { "ltr" }.to_string();
            choose(
                ui,
                "direction",
                tl!("Table direction").to_string(),
                &mut dir,
                &[("ltr", tl!("Left-to-right").to_string()), ("rtl", tl!("Right-to-left").to_string())],
            );
            f.rtl = dir == "rtl";
        });
        Section::fixed(Label::from(tl!("Row").to_string())).id_salt("row").show(ui, |ui, _| {
            flag(ui, "heightOn", tl!("Specify height").to_string(), &mut f.row_height_on, true);
            length(ui, "height", tl!("Height").to_string(), &mut f.row_height, row, kind, f.row_height_on);
            let mut rule = if f.row_exact { "exact" } else { "atLeast" }.to_string();
            choose(
                ui,
                "rule",
                tl!("Row height is").to_string(),
                &mut rule,
                &[("atLeast", tl!("At least").to_string()), ("exact", tl!("Exactly").to_string())],
            );
            f.row_exact = rule == "exact";
            mixed_check(ui, "allowBreak", tl!("Allow row to break across pages").to_string(), "allowBreak", &mut f.allow_break, &mut f.mixed);
            mixed_check(ui, "headerRow", tl!("Repeat as header row on each page").to_string(), "headerRow", &mut f.header_row, &mut f.mixed);
        });
        Section::fixed(Label::from(tl!("Column").to_string())).id_salt("column").show(ui, |ui, _| {
            length(ui, "columnWidth", tl!("Width").to_string(), &mut f.column_width, wide, kind, true);
        });
        Section::fixed(Label::from(tl!("Cell").to_string())).id_salt("cell").show(ui, |ui, _| {
            flag(ui, "cellWidthOn", tl!("Preferred width").to_string(), &mut f.cell_width_on, true);
            length(ui, "cellWidth", tl!("Width").to_string(), &mut f.cell_width, wide, kind, f.cell_width_on);
            choose(
                ui,
                "valign",
                tl!("Vertical alignment").to_string(),
                &mut f.valign,
                &[("top", tl!("Top").to_string()), ("center", tl!("Center").to_string()), ("bottom", tl!("Bottom").to_string())],
            );
        });
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let changes = self.form.changes(&self.basis);
        if changes.as_object().is_some_and(|m| m.is_empty()) { Vec::new() } else { vec![("table.properties".to_string(), changes)] }
    }
}
