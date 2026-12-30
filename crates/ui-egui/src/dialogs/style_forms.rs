//! New Style and Modify Style. Each ends in one command (`styles.create`, `styles.modify`), held until the
//! command answers so a refusal shows in the dialog.

use std::sync::Arc;

use craft::behavior::{SelectionChange, keyed};
use craft::font_manager::Catalog;
use craft::font_manager::picker::FontPickerSettings;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, CollectionEvent, Entry, Props as _, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, HeldAnswer, HeldOk, StackDialog, dialog_id};
use craft::ui::form::Field;
use craft::ui::layout_components::Row;
use craft::ui::patterns::form_dialogs::{DialogFields, FormDialog, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::UnitKind;
use craft::ui::sections::Section;
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use craft::ui::text::{NumberField, TextField};
use egui::{Context, Ui};
use serde_json::{Value, json};
use wordcraft_geom::Unit;

use super::host::{DialogHooks, Settle, open_with, run_as_one_step};
use super::styles::{ManageStylesDialog, label};
use crate::WordApp;

const NEW_KEY: &str = "newStyle";
const MODIFY_KEY: &str = "modifyStyle";

/// The values of Modify Style.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ModifyStyleForm {
    id: String,
    name: String,
    font: String,
    /// The East Asian font (Chinese, Japanese and Korean text) as the Asian text font box shows it; empty for none.
    font_ea: String,
    /// Whether the Asian text font box is shown: under the Font dialog's condition, read for the style.
    asian: bool,
    size: f64,
    bold: bool,
    italic: bool,
    /// `RRGGBB`, or "auto".
    color: String,
    before: f64,
    after: f64,
    /// Visual alignment (`left`, `center`, `right`, `justify`, or `distribute`).
    align: String,
    /// Visual left indent in points.
    left: f64,
    /// Visual right indent in points.
    right: f64,
    /// First-line indent in points (negative = hanging).
    first: f64,
    /// True if this is a character style (paragraph formatting hidden).
    is_char: bool,
    /// Right-to-left paragraph text direction.
    bidi: bool,
    /// Current tab index: 0 Font, 1 Paragraph.
    tab: u8,
    /// Interface measurement unit for length fields.
    unit: Unit,
    /// "New documents based on this template": OK also saves the style in the Normal template
    /// (`styles.setDefault`, #4237); off, the change is this document's only.
    new_documents: bool,
    /// The fields as the dialog opened: OK sends only what changed since (#4237 review).
    start: Option<Box<ModifyStyleForm>>,
}

impl ModifyStyleForm {
    /// What the style resolves to now. `None` for an unknown style.
    fn read(app: &WordApp, id: &str) -> Option<ModifyStyleForm> {
        let st = app.session.doc.styles.get(id)?;
        let rc = app.session.doc.styles.resolve_char(
            if st.kind == wordcraft_doc::StyleKind::Paragraph { Some(id) } else { None },
            &wordcraft_doc::CharProps {
                style: if st.kind == wordcraft_doc::StyleKind::Character { Some(id.into()) } else { None },
                ..Default::default()
            },
        );
        let rp = app.session.doc.styles.resolve_para(&wordcraft_doc::ParaProps { style: Some(id.into()), ..Default::default() });
        let is_char = st.kind == wordcraft_doc::StyleKind::Character;
        let (vl, vr) = rp.visual_indents();
        // As the Font dialog shows a run's East Asian font: a theme slot shows its face, or the style's font
        // when the theme names none.
        let (font_ea, named_ea) = match rc.font_ea_theme {
            Some(_) => {
                let face = wordcraft_layout::para::east_asian_font(&app.session.doc, &rc);
                (face.unwrap_or(&rc.font).to_string(), face.is_some())
            }
            None => {
                let face = rc.font_ea.as_deref().filter(|f| !f.trim().is_empty());
                (face.unwrap_or_default().to_string(), face.is_some())
            }
        };
        let lang = crate::i18n::current().code();
        let asian = named_ea || ["zh", "ja", "ko"].iter().any(|l| lang.starts_with(l)) || has_east_asian_text(&app.session.doc);
        let form = ModifyStyleForm {
            id: id.into(),
            name: st.name.clone(),
            font: rc.font,
            font_ea,
            asian,
            size: f64::from(rc.size),
            bold: rc.bold,
            italic: rc.italic,
            color: match rc.color {
                wordcraft_doc::TextColor::Rgb(c) => c.hex(),
                wordcraft_doc::TextColor::Auto => "auto".into(),
            },
            before: f64::from(rp.space_before),
            after: f64::from(rp.space_after),
            align: format!("{:?}", rp.align.visual(rp.bidi)).to_lowercase(),
            left: f64::from(vl),
            right: f64::from(vr),
            first: f64::from(rp.indent_first),
            is_char,
            bidi: rp.bidi,
            tab: 0,
            unit: app.session.units(),
            new_documents: false,
            start: None,
        };
        Some(ModifyStyleForm { start: Some(Box::new(form.clone())), ..form })
    }

    /// Builds `(name_changed, chr, para)` diffs against `self.start`; `font` is the family as the document stores
    /// it, and `font_ea` the East Asian one when the Asian text font box was changed to a font.
    fn diff_parts(
        &self,
        font: &str,
        font_changed: bool,
        font_ea: Option<&str>,
        bidi: bool,
    ) -> (bool, serde_json::Map<String, Value>, serde_json::Map<String, Value>) {
        let w = self.start.as_deref();
        let name_changed = w.is_none_or(|w| w.name != self.name);
        let mut chr = serde_json::Map::new();
        if font_changed {
            chr.insert("font".into(), json!(font));
        }
        if let Some(font_ea) = font_ea {
            chr.insert("fontEa".into(), json!(font_ea));
        }
        if w.is_none_or(|w| (self.size - w.size).abs() > 1e-3) {
            chr.insert("size".into(), json!(self.size));
        }
        if w.is_none_or(|w| w.bold != self.bold) {
            chr.insert("bold".into(), json!(self.bold));
        }
        if w.is_none_or(|w| w.italic != self.italic) {
            chr.insert("italic".into(), json!(self.italic));
        }
        // Automatic too, as the Font dialog sends it; an unparsable colour sends none.
        if w.is_none_or(|w| w.color != self.color)
            && let Some(c) = wordcraft_doc::TextColor::parse(&self.color).and_then(|c| serde_json::to_value(c).ok())
        {
            chr.insert("color".into(), c);
        }
        let mut para = serde_json::Map::new();
        if !self.is_char {
            if w.is_none_or(|w| w.align != self.align) {
                let logical_align = if bidi {
                    match self.align.as_str() {
                        "left" => "right",
                        "right" => "left",
                        other => other,
                    }
                } else {
                    self.align.as_str()
                };
                para.insert("align".into(), json!(logical_align));
            }
            let left_changed = w.is_none_or(|w| (self.left - w.left).abs() > 1e-3);
            let right_changed = w.is_none_or(|w| (self.right - w.right).abs() > 1e-3);
            let first_changed = w.is_none_or(|w| (self.first - w.first).abs() > 1e-3);
            if bidi {
                if left_changed {
                    para.insert("indentRight".into(), json!(self.left));
                }
                if right_changed {
                    para.insert("indentLeft".into(), json!(self.right));
                }
            } else {
                if left_changed {
                    para.insert("indentLeft".into(), json!(self.left));
                }
                if right_changed {
                    para.insert("indentRight".into(), json!(self.right));
                }
            }
            if first_changed {
                para.insert("indentFirst".into(), json!(self.first));
            }
            if w.is_none_or(|w| (self.before - w.before).abs() > 1e-3) {
                para.insert("spaceBefore".into(), json!(self.before));
            }
            if w.is_none_or(|w| (self.after - w.after).abs() > 1e-3) {
                para.insert("spaceAfter".into(), json!(self.after));
            }
        }
        (name_changed, chr, para)
    }

    /// The `styles.modify` parameters; `font` is the family as the document stores it. Only what changed since the
    /// dialog opened: it shows the style's resolved formatting, and sending it all would give the style a font and
    /// size of its own, in this document and, saved for new documents, in those; and a change made meanwhile (an
    /// agent) stays on the fields the user left alone (#4237 review).
    #[cfg(test)]
    fn params(&self, font: &str) -> Value {
        let font_changed = self.start.as_deref().is_none_or(|w| w.font != self.font);
        let was_ea = self.start.as_deref().map(|w| w.font_ea.trim()).unwrap_or_default();
        let (_, chr, para) = self.diff_parts(font, font_changed, changed_font_ea(self.font_ea.trim(), was_ea), self.bidi);
        json!({"style": self.id, "name": self.name, "chr": chr, "para": para})
    }

    /// The `styles.modify` parameters for fields that changed since `start`, or `None` when nothing changed so an
    /// untouched OK leaves the style's own properties and base-style inheritance intact (#5833).
    fn edited_params(&self, font: &str, start_font: &str, font_ea: Option<&str>, bidi: bool) -> Option<Value> {
        let (name_changed, chr, para) = self.diff_parts(font, font != start_font, font_ea, bidi);
        let mut params = serde_json::Map::new();
        params.insert("style".into(), json!(self.id));
        if name_changed {
            params.insert("name".into(), json!(self.name));
        }
        if !chr.is_empty() {
            params.insert("chr".into(), Value::Object(chr));
        }
        if !para.is_empty() {
            params.insert("para".into(), Value::Object(para));
        }
        (params.len() > 1).then_some(Value::Object(params))
    }
}

/// The East Asian font OK gives the style: what the Asian text font box holds (`now`, as the document stores it)
/// when that is a font other than the one the dialog opened on (`was`). An emptied box sets none, as in the Font
/// dialog: `styles.modify` has no way to take a font off a style.
fn changed_font_ea<'a>(now: &'a str, was: &str) -> Option<&'a str> {
    (!now.is_empty() && now != was).then_some(now)
}

/// Whether the document's body has Chinese, Japanese or Korean text, which the Asian text font is for.
fn has_east_asian_text(doc: &wordcraft_doc::Document) -> bool {
    let body = wordcraft_doc::StoryRef::Body;
    doc.para_paths(body).iter().filter_map(|path| doc.para(body, path)).any(|p| p.plain_text().chars().any(super::font::east_asian_char))
}

/// What the Modify Style body asks of the app.
enum Request {
    /// The font box's Add Font… entry.
    AddFont,
}

/// Modify Style on the dialog stack, over a font box that needs the app's catalog and recent fonts.
pub(crate) struct ModifyStyleDialog {
    id: DialogId,
    form: ModifyStyleForm,
    held: HeldAnswer<ModifyStyleForm>,
    catalog: Arc<Catalog>,
    settings: FontPickerSettings,
    /// The face East Asian text is drawn in while the Asian text font is not installed: its box's missing-font note.
    shown_as_ea: Option<String>,
    /// The `(font, font_ea, font generation)` that `shown_as_ea` was worked out for.
    notes_for: Option<(String, String, u64)>,
    requests: Vec<Request>,
}

/// Opens New Style (`newStyle`) or Modify Style (`modifyStyle`, for `params["style"]`) over `parent`; `None` for another
/// name and for an unknown style (TOC1–TOC9 may be absent).
pub(crate) fn open(app: &mut WordApp, name: &str, params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    match name {
        NEW_KEY => open_new_with(app, "Normal", parent),
        MODIFY_KEY => {
            let id = params.get("style")?.as_str()?;
            let dialog = modify_dialog(app, id)?;
            Some(open_with(app, parent, dialog, modify_hooks()))
        }
        _ => None,
    }
}

/// Opens Modify Style for the style `id`, or nothing for an unknown style.
pub(crate) fn modify_style(app: &mut WordApp, id: &str) -> Option<DialogId> {
    let dialog = modify_dialog(app, id)?;
    Some(open_with(app, None, dialog, modify_hooks()))
}

/// Opens Modify Style over `parent`, which stays open under it; nothing for an unknown style (TOC1–TOC9 may be absent).
pub(crate) fn open_modify_child(app: &mut WordApp, id: &str, parent: DialogId) -> Option<DialogId> {
    let dialog = modify_dialog(app, id)?;
    Some(open_with(app, Some(parent), dialog, modify_hooks()))
}

fn modify_dialog(app: &mut WordApp, id: &str) -> Option<ModifyStyleDialog> {
    let form = ModifyStyleForm::read(app, id)?;
    // PLAN: assumed `WordApp::font_catalog(&self) -> Arc<Catalog>` and `WordApp::font_picker_settings(&self) -> FontPickerSettings` (ribbon-w11, rb.A5).
    Some(ModifyStyleDialog {
        id: dialog_id(MODIFY_KEY),
        form,
        held: HeldAnswer::default(),
        catalog: app.font_catalog(),
        settings: app.font_picker_settings(),
        shown_as_ea: None,
        notes_for: None,
        requests: Vec::new(),
    })
}

fn modify_hooks() -> DialogHooks {
    DialogHooks { prepare: Some(modify_prepare), settle: modify_settle }
}

/// Alignment choices on the Paragraph tab of Modify Style, preserving `"distribute"` (as
/// `"Distributed"`) or any unknown alignment already on the style.
pub(super) fn alignment_entries(current: &str) -> Vec<Entry<String>> {
    let aligns = [("left", tl!("Left")), ("center", tl!("Center")), ("right", tl!("Right")), ("justify", tl!("Justify"))];
    let mut entries: Vec<Entry<String>> = aligns.iter().map(|(k, l)| Entry::new((*k).to_string(), label(*l))).collect();
    if current == "distribute" {
        entries.push(Entry::new("distribute".to_string(), label(tl!("Distributed"))));
    } else if !aligns.iter().any(|(k, _)| *k == current) && !current.is_empty() {
        entries.push(Entry::new(current.to_string(), label(current)));
    }
    entries
}

/// Draws the Modify Style dialog body: Name, Font/Paragraph tabs for paragraph styles, and formatting fields.
fn body(
    ui: &mut Ui,
    form: &mut ModifyStyleForm,
    catalog: &Arc<Catalog>,
    settings: &mut FontPickerSettings,
    shown_as_ea: Option<&str>,
    requests: &mut Vec<Request>,
) {
    Field::new(label(tl!("Name:"))).show(ui, |ui, _| TextField::new(label(tl!("Name:")), Bind::bound(&mut form.name)).show(ui));
    if !form.is_char {
        let pages = [0u8, 1u8];
        let out = TabStrip::new(label(tl!("Modify Style"))).kind(TabKind::Text).shown(form.tab).natural_height(true).show_items(
            ui,
            &keyed(&pages, |t: &u8| *t),
            &mut |t, _| Tab::new(label(if *t == 0 { tl!("Font") } else { tl!("Paragraph") })),
        );
        for event in out.response.events {
            if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                && let Some(t) = keys.last()
            {
                form.tab = *t;
            }
        }
    }
    match if form.is_char { 0 } else { form.tab } {
        0 => {
            let actions = [label(tl!("Add Font…"))];
            // Two font boxes when East Asian text is in use, as in the Font dialog: the Asian text font, then the
            // Latin one. Each box's accessible name is its own visible label.
            if form.asian {
                Field::new(label(tl!("Asian text font:"))).show(ui, |ui, _| {
                    let mut out = crate::widgets::font_picker(
                        label(tl!("Asian text font:")),
                        Bind::bound(&mut form.font_ea),
                        catalog,
                        Bind::bound(settings),
                        &actions,
                        shown_as_ea,
                    )
                    .show(ui);
                    crate::widgets::font_box::name_picked_face(&mut out, &mut form.font_ea, catalog);
                    if out.action == Some(0) {
                        requests.push(Request::AddFont);
                    }
                });
            }
            let latin = if form.asian { tl!("Latin text font:") } else { tl!("Font:") };
            Field::new(label(latin)).show(ui, |ui, _| {
                let mut out =
                    crate::widgets::font_picker(label(latin), Bind::bound(&mut form.font), catalog, Bind::bound(settings), &actions, None).show(ui);
                crate::widgets::font_box::name_picked_face(&mut out, &mut form.font, catalog);
                if out.action == Some(0) {
                    requests.push(Request::AddFont);
                }
            });
            // The form keeps a number; a cleared box leaves the value as it was.
            let mut size = Some(form.size);
            Field::new(label(tl!("Size:")))
                .show(ui, |ui, _| NumberField::new(label(tl!("Size:")), Bind::bound(&mut size)).range(1.0..=1638.0).step(0.5).show(ui));
            Field::new(label(tl!("Color:"))).show(ui, |ui, _| TextField::new(label(tl!("Color:")), Bind::bound(&mut form.color)).show(ui));
            form.size = size.unwrap_or(form.size);
            Row::new().show(ui, |ui, _| {
                Checkbox::new(Bind::bound(&mut form.bold)).label(label(tl!("Bold"))).id_salt("bold").show(ui);
                Checkbox::new(Bind::bound(&mut form.italic)).label(label(tl!("Italic"))).id_salt("italic").show(ui);
            });
        }
        1 => {
            Field::new(label(tl!("Alignment:"))).show(ui, |ui, _| {
                let entries = alignment_entries(&form.align);
                if let Some(a) = Select::new(label(tl!("Alignment:")), Bind::given(form.align.clone()), &entries).show(ui).value().cloned() {
                    form.align = a;
                }
            });
            let lengths = crate::options::lengths(form.unit);
            let (mut left, mut right, mut first) = (Some(form.left), Some(form.right), Some(form.first));
            Section::fixed(label(tl!("Indentation"))).show(ui, |ui, _| {
                Field::new(label(tl!("Left:"))).show(ui, |ui, _| {
                    NumberField::length(label(tl!("Left:")), Bind::bound(&mut left), lengths).range(-792.0..=1584.0).id_salt("left").show(ui);
                });
                Field::new(label(tl!("Right:"))).show(ui, |ui, _| {
                    NumberField::length(label(tl!("Right:")), Bind::bound(&mut right), lengths).range(-792.0..=1584.0).id_salt("right").show(ui);
                });
                Field::new(label(tl!("First line:"))).show(ui, |ui, _| {
                    NumberField::length(label(tl!("First line:")), Bind::bound(&mut first), lengths).range(-792.0..=1584.0).id_salt("first").show(ui);
                });
            });
            form.left = left.unwrap_or(form.left);
            form.right = right.unwrap_or(form.right);
            form.first = first.unwrap_or(form.first);
            let (mut before, mut after) = (Some(form.before), Some(form.after));
            Section::fixed(label(tl!("Spacing"))).show(ui, |ui, _| {
                Field::new(label(tl!("Before:"))).show(ui, |ui, _| {
                    NumberField::new(label(tl!("Before:")), Bind::bound(&mut before))
                        .unit_kind(UnitKind::Points)
                        .range(0.0..=1584.0)
                        .id_salt("before")
                        .show(ui);
                });
                Field::new(label(tl!("After:"))).show(ui, |ui, _| {
                    NumberField::new(label(tl!("After:")), Bind::bound(&mut after))
                        .unit_kind(UnitKind::Points)
                        .range(0.0..=1584.0)
                        .id_salt("after")
                        .show(ui);
                });
            });
            form.before = before.unwrap_or(form.before);
            form.after = after.unwrap_or(form.after);
        }
        _ => {}
    }
    Checkbox::new(Bind::bound(&mut form.new_documents)).label(label(tl!("New documents based on this template"))).id_salt("newDocuments").show(ui);
}

impl StackDialog for ModifyStyleDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn key(&self) -> Option<&str> {
        Some(MODIFY_KEY)
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let ModifyStyleDialog { form, held, catalog, settings, shown_as_ea, requests, .. } = self;
        let shown = FormDialog::new(label(tl!("Modify Style")), Bind::bound(form)).held(held).show(ui, |ui, _, form| {
            body(ui, form, catalog, settings, shown_as_ea.as_deref(), requests);
            true
        });
        shown.closed.map(|_| if shown.accepted.is_some() { DialogResult::Ok(()) } else { DialogResult::Cancel })
    }

    fn held_state(&self) -> Option<HeldOk> {
        self.held.state()
    }

    fn confirm(&mut self, _: &Context) -> Option<()> {
        if self.held.finish().is_some() {
            return Some(());
        }
        if !self.held.is_waiting() {
            self.held.file(self.form.clone());
        }
        None
    }

    fn set_json_field(&mut self, _: &Context, field: &str, value: Value) -> Result<(), String> {
        let wrong = || format!("wrong value for {field}");
        let f = &mut self.form;
        match field {
            "name" => f.name = value.as_str().ok_or_else(wrong)?.to_string(),
            "font" => f.font = value.as_str().ok_or_else(wrong)?.to_string(),
            "fontEa" => {
                f.font_ea = value.as_str().ok_or_else(wrong)?.to_string();
                // A font set from outside shows in its box.
                f.asian |= !f.font_ea.trim().is_empty();
            }
            "color" => f.color = value.as_str().ok_or_else(wrong)?.to_string(),
            "size" => f.size = value.as_f64().ok_or_else(wrong)?,
            "before" => f.before = value.as_f64().ok_or_else(wrong)?,
            "after" => f.after = value.as_f64().ok_or_else(wrong)?,
            "bold" => f.bold = value.as_bool().ok_or_else(wrong)?,
            "italic" => f.italic = value.as_bool().ok_or_else(wrong)?,
            "align" => f.align = value.as_str().ok_or_else(wrong)?.to_string(),
            "left" => f.left = value.as_f64().ok_or_else(wrong)?,
            "right" => f.right = value.as_f64().ok_or_else(wrong)?,
            "first" => f.first = value.as_f64().ok_or_else(wrong)?,
            "tab" => {
                // Only the tabs the dialog draws: Font (0), and Paragraph (1) for paragraph styles.
                let tab = value.as_u64().and_then(|t| u8::try_from(t).ok()).filter(|&t| t == 0 || (t == 1 && !f.is_char)).ok_or_else(wrong)?;
                f.tab = tab;
            }
            "newDocuments" => f.new_documents = value.as_bool().ok_or_else(wrong)?,
            _ => return Err(format!("unknown field {field}")),
        }
        Ok(())
    }

    fn json_fields(&self) -> Option<Value> {
        let f = &self.form;
        Some(json!({
            "name": f.name,
            "font": f.font,
            "fontEa": f.font_ea,
            "asian": f.asian,
            "size": f.size,
            "color": f.color,
            "bold": f.bold,
            "italic": f.italic,
            "before": f.before,
            "after": f.after,
            "align": f.align,
            "left": f.left,
            "right": f.right,
            "first": f.first,
            "isChar": f.is_char,
            "bidi": f.bidi,
            "tab": f.tab,
            "newDocuments": f.new_documents,
        }))
    }
}

/// Brings the recent fonts in for the font boxes, and the Asian text font box's missing-font note.
fn modify_prepare(app: &mut WordApp, id: DialogId) {
    let settings = app.font_picker_settings();
    let Some(d) = app.dialog_host.get_mut_by_id::<ModifyStyleDialog>(id) else { return };
    d.settings = settings;
    let font_gen = wordcraft_fonts::FontDb::global().generation();
    let now = (d.form.font.clone(), d.form.font_ea.clone(), font_gen);
    if !d.form.asian || d.notes_for.as_ref() == Some(&now) {
        return;
    }
    let first = d.notes_for.is_none();
    let was = d.shown_as_ea.clone();
    let was_family = d.notes_for.as_ref().map(|(_, ea, _)| ea.trim().to_string());
    let (font, font_ea) = (app.previews.font_stored(now.0.trim()), app.previews.font_stored(now.1.trim()));
    let shown_as = if font_ea.is_empty() { None } else { app.east_asian_font_box_warning(&font_ea, &font) };
    // The note appears beside the box, away from where the user is typing: say it too, as the Font dialog does.
    if !first
        && (shown_as != was || was_family.as_deref() != Some(now.1.trim()))
        && let Some(face) = &shown_as
    {
        let words = app.host.words().set::<craft::font_manager::missing::MissingFontsWords>();
        let note = format!("{} {}", words.shown_as.fill(&[("family", now.1.trim()), ("face", face)]), words.add_font.as_str());
        crate::announce::say(app, note);
    }
    if let Some(d) = app.dialog_host.get_mut_by_id::<ModifyStyleDialog>(id) {
        d.shown_as_ea = shown_as;
        d.notes_for = Some(now);
    }
}

/// Runs the held OK's command and answers it; hands the recent fonts back. True once the dialog is gone.
fn modify_settle(app: &mut WordApp, _: &Context, id: DialogId) -> Settle {
    if app.dialog_host.take_by_id::<ModifyStyleDialog>(id).is_some() {
        return Settle::Done;
    }
    let Some(d) = app.dialog_host.get_mut_by_id::<ModifyStyleDialog>(id) else { return Settle::Done };
    let requests = std::mem::take(&mut d.requests);
    let settings = d.settings.clone();
    let filed = d.held.take();
    for Request::AddFont in requests {
        let _ = app.run("font.add", json!({}));
    }
    app.set_font_picker_settings(settings);
    if let Some(form) = filed {
        let font = app.previews.font_stored(&form.font);
        let start_font = form.start.as_deref().map(|s| app.previews.font_stored(&s.font)).unwrap_or_default();
        let font_ea = app.previews.font_stored(form.font_ea.trim());
        let start_font_ea = form.start.as_deref().map(|s| app.previews.font_stored(s.font_ea.trim())).unwrap_or_default();
        // New documents too: in the same step, so a template that can't be saved changes nothing here either and the
        // dialog stays open with the user's edits (#4237 review).
        let current_bidi = app
            .session
            .doc
            .styles
            .get(&form.id)
            .map(|_| app.session.doc.styles.para_style_props(&form.id).0.bidi.unwrap_or(false))
            .unwrap_or(form.bidi);
        let mut commands = Vec::new();
        if let Some(params) = form.edited_params(&font, &start_font, changed_font_ea(&font_ea, &start_font_ea), current_bidi) {
            commands.push(("styles.modify".to_string(), params));
        }
        if form.new_documents {
            commands.push(("styles.setDefault".to_string(), json!({"style": form.id, "scope": "new"})));
        }
        let answer = if commands.is_empty() { Ok(()) } else { run_as_one_step(app, commands).map_err(label) };
        if answer.is_ok()
            && let Some(parent) = app.dialog_host.stack().parent(id)
            && let Some(manage) = app.dialog_host.get_mut_by_id::<ManageStylesDialog>(parent)
        {
            manage.select(form.id.clone());
        }
        if let Some(d) = app.dialog_host.get_mut_by_id::<ModifyStyleDialog>(id) {
            d.held.answer(answer);
        }
    }
    Settle::Keep
}

/// Opens New Style based on the style named `based_on`, over `parent` (Manage Styles).
pub(crate) fn open_new_child(app: &mut WordApp, based_on: &str, parent: DialogId) -> Option<DialogId> {
    open_new_with(app, based_on, Some(parent))
}

/// `None` before the first frame: the dialog reads its remembered values through the egui context.
fn open_new_with(app: &mut WordApp, based_on: &str, parent: Option<DialogId>) -> Option<DialogId> {
    let ctx = app.ctx.clone()?;
    let fields = DialogFields::from_pairs([("name", "Style1"), ("basedOn", based_on)]);
    let (name_default, based_default) = ("Style1".to_string(), based_on.to_string());
    let dialog = HostedParamDialog::command(&ctx, NEW_KEY, fields, move |_| {
        let params = vec![
            Param::new("name", label(tl!("Name:")), ParamKind::text(name_default.clone())),
            Param::new("basedOn", label(tl!("Style based on:")), ParamKind::text(based_default.clone())),
        ];
        ParamDialog::new(NEW_KEY, label(tl!("Create New Style")), params)
            .footer_note(label(tl!("The new style takes the formatting of the current paragraph.")))
    })
    .held_ok();
    Some(open_with(app, parent, dialog, DialogHooks { prepare: None, settle: new_settle }))
}

/// Runs `styles.create` for the held OK, answers it, and selects the created style in Manage Styles when that is the parent.
fn new_settle(app: &mut WordApp, _: &Context, id: DialogId) -> Settle {
    if app.dialog_host.take_by_id::<HostedParamDialog>(id).is_some() {
        return Settle::Done;
    }
    let Some(d) = app.dialog_host.get_mut_by_id::<HostedParamDialog>(id) else { return Settle::Done };
    let Some(ok) = d.take_ok() else { return Settle::Keep };
    let text = |k: &str| ok.fields.text(k).unwrap_or_default().to_string();
    let result = app.run("styles.create", json!({"name": text("name"), "basedOn": text("basedOn")}));
    let answer = match result {
        Ok(v) => {
            let created = v.get("id").and_then(Value::as_str).map(str::to_string);
            if let (Some(created), Some(parent)) = (created, app.dialog_host.stack().parent(id))
                && let Some(manage) = app.dialog_host.get_mut_by_id::<ManageStylesDialog>(parent)
            {
                manage.select(created);
            }
            Ok(())
        }
        Err(e) => Err(label(e)),
    };
    if let Some(d) = app.dialog_host.get_mut_by_id::<HostedParamDialog>(id) {
        d.answer_ok(answer);
    }
    Settle::Keep
}

#[cfg(test)]
mod tests {
    use wordcraft_doc::{Document, TextColor};

    use super::*;

    fn app() -> WordApp {
        WordApp::new(wordcraft_engine::Session::new(Document::new()), crate::Services::default())
    }

    fn keys(v: &Value, part: &str) -> Vec<String> {
        v[part].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }

    /// The dialog shows the resolved formatting, so sending it all would give Strong a font and size of its own.
    #[test]
    fn modify_style_saves_only_what_was_changed() {
        let a = app();
        let mut form = ModifyStyleForm::read(&a, "Strong").expect("Strong");
        form.italic = true;
        let params = form.params("Calibri");
        assert_eq!(keys(&params, "chr"), ["italic"], "{params}");
        assert!(keys(&params, "para").is_empty(), "{params}");
    }

    #[test]
    fn modify_style_sets_colour_back_to_automatic() {
        let mut a = app();
        a.run("styles.modify", json!({"style": "Strong", "chr": {"color": "FF0000"}})).unwrap();
        let mut form = ModifyStyleForm::read(&a, "Strong").expect("Strong");
        form.color = "auto".into();
        a.run("styles.modify", form.params("Calibri")).unwrap();
        assert_eq!(a.session.doc.styles.get("Strong").and_then(|s| s.chr.color), Some(TextColor::Auto));
    }

    #[test]
    fn modify_style_sends_each_changed_field() {
        let mut a = app();
        a.run("styles.modify", json!({"style": "Heading1", "chr": {"bold": true}})).unwrap();
        let font = a.session.doc.styles.get("Heading1").and_then(|s| s.chr.font.clone());
        let mut form = ModifyStyleForm::read(&a, "Heading1").expect("Heading1");
        form.size = 23.0;
        form.bold = false;
        form.color = "00FF00".into();
        form.before = 7.0;
        form.after = 9.0;
        a.run("styles.modify", form.params("Calibri")).unwrap();
        let st = a.session.doc.styles.get("Heading1").expect("Heading1");
        assert_eq!((st.chr.size, st.chr.bold), (Some(23.0), Some(false)));
        assert_eq!(st.chr.color, Some(TextColor::Rgb(wordcraft_doc::Rgb(0, 255, 0))));
        assert_eq!((st.para.space_before, st.para.space_after), (Some(7.0), Some(9.0)));
        assert_eq!(st.chr.font, font, "the font was left alone");
    }

    /// A change made while the dialog is open (an agent over the control channel) stays on fields the user left alone.
    #[test]
    fn modify_style_keeps_changes_made_while_it_is_open() {
        let mut a = app();
        let mut form = ModifyStyleForm::read(&a, "Strong").expect("Strong");
        form.italic = true;
        a.run("styles.modify", json!({"style": "Strong", "chr": {"size": 30.0}})).unwrap();
        a.run("styles.modify", form.params("Calibri")).unwrap();
        let st = a.session.doc.styles.get("Strong").expect("Strong");
        assert_eq!((st.chr.italic, st.chr.size), (Some(true), Some(30.0)), "the size set meanwhile stays");
    }
}
