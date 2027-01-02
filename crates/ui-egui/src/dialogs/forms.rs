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
use craft::ui::runtime::env::{Label, LengthUnits, UnitKind};
use craft::ui::sections::Section;
use craft::ui::text::{NumberField, TextField};

use super::host::{Asks, WordForm, captioned, labelled, open_form};
use wordcraft_engine::cmd::file::CustomType;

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
/// refreshing File › Info); Cancel sends nothing. Each property has Word's Type (Text, Date,
/// Number, Yes or no), validated as `file.properties` validates it. A property of a kind with
/// no such type (Zotero's raw XML, currency) keeps its stored form — the dialog lists it but
/// refuses to change it (Delete still removes one outright).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomPropertiesForm {
    /// The working copy, in document order.
    pub props: Vec<wordcraft_doc::CustomProp>,
    /// What the document held when the dialog opened; OK sends only what differs.
    start: Vec<wordcraft_doc::CustomProp>,
    /// The row the list selection is on.
    pub selected: usize,
    /// The name/type/value boxes under the list.
    pub name: String,
    pub kind: CustomType,
    pub value: String,
    /// The Yes / No radio buttons that replace the Value box for Yes or no.
    pub yes: bool,
    /// The last error to show under the form (a refused name, a failed command).
    pub message: String,
}

/// Word's label for a property type.
pub(super) fn custom_type_label(t: CustomType) -> &'static str {
    match t {
        CustomType::Text => "Text",
        CustomType::Date => "Date",
        CustomType::Number => "Number",
        CustomType::YesNo => "Yes or no",
    }
}

/// A stored value as the Value box and the list show it: a date's `YYYY-MM-DD` part, Yes or
/// No for a yes/no property, anything else as stored.
fn custom_shown_value(p: &wordcraft_doc::CustomProp) -> String {
    match CustomType::of_kind(&p.kind) {
        Some(CustomType::Date) => p.value.split('T').next().unwrap_or("").to_string(),
        Some(CustomType::YesNo) => if custom_bool(&p.value) { tl!("Yes") } else { tl!("No") }.to_string(),
        _ => p.value.clone(),
    }
}

/// A stored `vt:bool` value (`true`/`1`, any case, means yes).
fn custom_bool(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "1")
}

/// The list row for a property: name, value and type, e.g. `Pages = 12 (Number)`.
pub(super) fn custom_row(p: &wordcraft_doc::CustomProp) -> String {
    let ty = CustomType::of_kind(&p.kind).map_or(p.kind.as_str(), |t| tl!(custom_type_label(t)));
    format!("{} = {} ({ty})", p.name, custom_shown_value(p))
}

/// `value` as `file.properties` stores it for a property typed `kind`: its variant kind and
/// normalized value, or why the engine refuses it.
fn custom_stored(kind: CustomType, value: &str) -> Result<(&'static str, String), String> {
    let max = wordcraft_engine::cmd::file::MAX_CUSTOM_VALUE;
    if value.len() > max {
        return Err(crate::i18n::fmt(tl!("Property values are at most {max} bytes."), &[("max", &max.to_string())]));
    }
    wordcraft_engine::cmd::file::parse_custom_value(kind, &wordcraft_engine::p::line_feeds(value))
        .map_err(|()| crate::i18n::fmt(tl!("The value entered does not match the {type} type."), &[("type", tl!(custom_type_label(kind)))]))
}

/// Whether `file.properties` takes the bookmark target a changed property carries along. An
/// imported one can be over its limit, and OK would then refuse every change made in the dialog.
fn custom_target_fits(p: &wordcraft_doc::CustomProp) -> Result<(), String> {
    let max = wordcraft_engine::cmd::file::MAX_CUSTOM_VALUE;
    if p.link_target.as_ref().is_some_and(|t| t.len() > max) {
        return Err(crate::i18n::fmt(
            tl!("This property's bookmark link is over {max} bytes, so it can't be changed."),
            &[("max", &max.to_string())],
        ));
    }
    Ok(())
}

impl CustomPropertiesForm {
    pub(crate) fn read(app: &WordApp) -> Self {
        let props = app.session.doc.custom_props.clone();
        let mut form = Self {
            props: props.clone(),
            start: props,
            selected: 0,
            name: String::new(),
            kind: CustomType::Text,
            value: String::new(),
            yes: true,
            message: String::new(),
        };
        // The first row is highlighted, so its fields are ready to modify, as in Word.
        form.select(0);
        form
    }

    /// Clicking a row: it fills the name, type and value boxes, as in Word.
    pub(crate) fn select(&mut self, i: usize) {
        self.selected = i;
        self.message.clear();
        match self.props.get(i) {
            Some(p) => {
                self.name = p.name.clone();
                self.kind = CustomType::of_kind(&p.kind).unwrap_or(CustomType::Text);
                self.yes = self.kind != CustomType::YesNo || custom_bool(&p.value);
                self.value = if self.kind == CustomType::YesNo { String::new() } else { custom_shown_value(p) };
            }
            None => {
                self.name.clear();
                self.value.clear();
                self.kind = CustomType::Text;
                self.yes = true;
            }
        }
    }

    /// Validate the name independently of the displayed value, which can omit stored data.
    fn form_name(&self) -> Result<String, String> {
        let max_name = wordcraft_engine::cmd::file::MAX_CUSTOM_NAME;
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > max_name {
            return Err(crate::i18n::fmt(tl!("Property names are 1–{max} characters."), &[("max", &max_name.to_string())]));
        }
        Ok(name.to_string())
    }

    /// The typed name with the stored kind and value, validated against the engine's own
    /// limits and type rules (`file.properties`, which refuses them the same way).
    fn form(&self) -> Result<(String, &'static str, String), String> {
        let name = self.form_name()?;
        // The Value box is hidden for Yes or no, so what was typed there before doesn't count.
        let value = if self.kind == CustomType::YesNo { if self.yes { "yes" } else { "no" } } else { self.value.as_str() };
        let (kind, value) = custom_stored(self.kind, value)?;
        Ok((name, kind, value))
    }

    /// Whether the type and value boxes still show `p` as stored. They can show less than is
    /// stored (a date without its time), so such a property keeps its stored form.
    fn shows(&self, p: &wordcraft_doc::CustomProp) -> bool {
        CustomType::of_kind(&p.kind) == Some(self.kind)
            && if self.kind == CustomType::YesNo { self.yes == custom_bool(&p.value) } else { self.value == custom_shown_value(p) }
    }

    /// Add: the typed property joins the list, replacing a property of the same name
    /// (names compare case-insensitively, as in Word and the engine). One the boxes show
    /// unedited stays as stored.
    pub(crate) fn add(&mut self) {
        let same = |p: &wordcraft_doc::CustomProp| p.name.eq_ignore_ascii_case(self.name.trim());
        if let Some(i) = self.props.iter().position(|p| same(p) && self.shows(p)) {
            self.message.clear();
            self.selected = i;
            return;
        }
        // A property already of this name keeps its bookmark target.
        let form =
            self.form().and_then(|f| self.props.iter().find(|p| p.name.eq_ignore_ascii_case(&f.0)).map_or(Ok(()), custom_target_fits).map(|()| f));
        match form {
            Ok((name, kind, value)) => {
                self.message.clear();
                match self.props.iter().position(|p| p.name.eq_ignore_ascii_case(&name)) {
                    Some(i) if self.props.get(i).is_some_and(|p| CustomType::of_kind(&p.kind).is_none()) => {
                        self.message = tl!("Properties of this type can't be changed.").to_string();
                    }
                    Some(i) => {
                        if let Some(p) = self.props.get_mut(i) {
                            p.kind = kind.to_string();
                            p.value = value;
                        }
                        self.selected = i;
                    }
                    None => {
                        self.props.push(wordcraft_doc::CustomProp { name, kind: kind.to_string(), value, ..Default::default() });
                        self.selected = self.props.len().saturating_sub(1);
                    }
                }
            }
            Err(m) => self.message = m,
        }
    }

    /// Modify: the selected property takes the typed name, type and value; a different name
    /// moves it there (replacing a property already of that name). A refused form keeps the
    /// list as it was.
    pub(crate) fn modify(&mut self) {
        let Some(old) = self.props.get(self.selected).cloned() else {
            self.message = tl!("Select a property to change.").to_string();
            return;
        };
        let fixed = |p: &wordcraft_doc::CustomProp| CustomType::of_kind(&p.kind).is_none();
        if fixed(&old) {
            self.message = tl!("Properties of this type can't be changed.").to_string();
            return;
        }
        if self.name == old.name && self.shows(&old) {
            self.message.clear();
            return;
        }
        let form = if self.shows(&old) {
            self.form_name().and_then(|name| {
                let mut value = old.value.clone();
                if name != old.name {
                    // Renames create a new property through the command parser. Refuse
                    // values it would round or otherwise change; booleans may normalize.
                    let stored =
                        if self.kind == CustomType::YesNo { if custom_bool(&old.value) { "true" } else { "false" } } else { old.value.as_str() };
                    // A whole number outside i32 is stored as a double, which must hold it exactly.
                    let exact = self.kind != CustomType::Number || stored.trim().parse::<i128>().map_or(true, |n| (n as f64) as i128 == n);
                    let refused = || tl!("This property can't be renamed without changing its value.").to_string();
                    let parsed = match custom_stored(self.kind, stored) {
                        Ok((_, parsed)) => parsed,
                        // Imported text has no form that doesn't fit but one that is too long: say so.
                        Err(m) => return Err(if self.kind == CustomType::Text { m } else { refused() }),
                    };
                    let same = match self.kind {
                        CustomType::Text => true,
                        CustomType::YesNo => custom_bool(&parsed) == custom_bool(&old.value),
                        CustomType::Date | CustomType::Number => exact && parsed == old.value,
                    };
                    if !same {
                        return Err(refused());
                    }
                    value = parsed;
                }
                Ok((name, old.kind.clone(), value))
            })
        } else {
            self.form().map(|(name, kind, value)| (name, kind.to_string(), value))
        };
        let form = form.and_then(|f| custom_target_fits(&old).map(|()| f));
        let (name, kind, value) = match form {
            Ok(f) => f,
            Err(m) => {
                self.message = m;
                return;
            }
        };
        if self.props.iter().enumerate().any(|(i, p)| i != self.selected && fixed(p) && p.name.eq_ignore_ascii_case(&name)) {
            self.message = tl!("Properties of this type can't be changed.").to_string();
            return;
        }
        self.message.clear();
        self.props.remove(self.selected);
        match self.props.iter().position(|p| p.name.eq_ignore_ascii_case(&name)) {
            Some(i) => {
                if let Some(p) = self.props.get_mut(i) {
                    p.kind = kind.to_string();
                    p.value = value;
                    p.link_target = old.link_target;
                }
                self.selected = i;
            }
            None => {
                let i = self.selected.min(self.props.len());
                self.props.insert(i, wordcraft_doc::CustomProp { name, kind: kind.to_string(), value, ..old });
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
    /// null, one added or changed carries its value, its type when it isn't text, and any
    /// bookmark target. Untouched properties aren't sent, so one of a kind the dialog doesn't
    /// edit (Zotero's raw XML, a 64-bit integer) keeps its stored form. A rename that only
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
                .is_none_or(|was| was.name != p.name || was.kind != p.kind || was.value != p.value || was.link_target != p.link_target);
            if changed {
                // A rename removes the old property before creating the new one. Carry its
                // target too, including an explicit unlink when replacing a linked property.
                let linked = p.link_target.is_some() || self.start.iter().any(|q| q.name.eq_ignore_ascii_case(&p.name) && q.link_target.is_some());
                let ty = CustomType::of_kind(&p.kind).unwrap_or(CustomType::Text);
                let value = match (linked, ty) {
                    (false, CustomType::Text) => json!(p.value),
                    (false, ty) => json!({"value": p.value, "type": ty.id()}),
                    (true, ty) => json!({"value": p.value, "type": ty.id(), "linkTarget": p.link_target}),
                };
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
        let rows: Vec<String> = self.props.iter().map(custom_row).collect();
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
        let types: Vec<Entry<String>> =
            CustomType::ALL.iter().map(|t| Entry::new(t.id().to_string(), Label::from(tl!(custom_type_label(*t))))).collect();
        let picked = labelled(ui, Label::from(tl!("Type:").to_string()), |name, ui| {
            Select::new(name, Bind::given(self.kind.id().to_string()), &types).id_salt("type").show(ui)
        });
        if let Some(t) = picked.and_then(|out| out.value().cloned()).and_then(|id| CustomType::from_id(&id)) {
            self.kind = t;
        }
        if self.kind == CustomType::YesNo {
            // Word's Yes / No buttons take the Value box's place for a Yes or no property.
            let mut yes = if self.yes { "yes" } else { "no" }.to_string();
            choose(ui, "yesNo", tl!("Value:").to_string(), &mut yes, &[("yes", tl!("Yes").to_string()), ("no", tl!("No").to_string())]);
            self.yes = yes == "yes";
        } else {
            let typed = labelled(ui, Label::from(tl!("Value:").to_string()), |name, ui| {
                TextField::new(name, Bind::given(self.value.clone())).id_salt("value").show(ui)
            });
            if let Some(text) = typed.and_then(|out| out.value().cloned()) {
                self.value = text;
            }
        }
        if !self.message.is_empty() {
            // A refusal is announced to a screen reader as it appears (an Alert node).
            Notice::new(Tone::Bad, Label::from(self.message.clone())).layout(NoticeLayout::Inline).announce(Politeness::Assertive).show(ui);
        }
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        if self.props == self.start { Vec::new() } else { vec![("file.properties".to_string(), self.params())] }
    }
}

/// The Table Properties dialog's fields. Lengths are in points; the length fields show them in the interface unit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TableForm {
    pub width_on: bool,
    pub width: f32,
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
        let tw = wordcraft_engine::cmd::page::sect(s).text_width();
        let width = t.props.width_pct.filter(|p| *p > 0.0).map(|p| tw * p.min(100.0) / 100.0).or(t.props.width.filter(|w| *w > 0.0));
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        Some(TableForm {
            width_on: width.is_some(),
            width: fin(width.unwrap_or(tw)),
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
        })
    }

    /// `table.properties` parameters for what differs from `basis` (empty when nothing does).
    pub fn changes(&self, basis: &TableForm) -> Value {
        let moved = |a: f32, b: f32| (a - b).abs() > 1e-4;
        let mut v = serde_json::Map::new();
        if self.width_on != basis.width_on || (self.width_on && moved(self.width, basis.width)) {
            v.insert("width".into(), if self.width_on { json!(self.width) } else { Value::Null });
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

    fn body(&mut self, ui: &mut Ui, cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        let _ = (cx, asks);
        let f = &mut self.form;
        let kind = f.unit.map_or(LengthUnits::new(UnitKind::Points, UnitKind::Points, 96.0), crate::options::lengths);
        let (wide, row, indent) = ((7.2, 1584.0), (1.44, 1584.0), (-792.0, 1584.0));
        Section::fixed(Label::from(tl!("Table").to_string())).id_salt("table").show(ui, |ui, _| {
            flag(ui, "widthOn", tl!("Preferred width").to_string(), &mut f.width_on, true);
            length(ui, "width", tl!("Width").to_string(), &mut f.width, wide, kind, f.width_on);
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
