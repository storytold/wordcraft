//! Define New List Style (Home › Paragraph › Multilevel List, #3805): a named list style whose
//! levels every list using it follows. The form reuses Define New Multilevel List's levels, preview
//! and dialog (Format › Numbering…), and the number's Font dialog (Format › Font…). OK runs one
//! `list.defineStyle`, so agents get the same style without it.

use craft::behavior::keyed;
use craft::color_ui::ui::ColorPickerTab;
use craft::font_manager::picker::FontPickerSettings;
use craft::ui::buttons::{Button, ControlPlace, IconButton, ToggleButton};
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, Entry, Gap, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, Trigger,
};
use craft::ui::controls::disclosure::DisclosureGlyph;
use craft::ui::dialog::DialogId;
use craft::ui::display::{Divider, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::Row;
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::{ComboBox, Select};
use craft::ui::runtime::env::Label;
use craft::ui::sections::Section;
use craft::ui::style::TypeRole;
use craft::ui::text::{NumberField, TextField};
use craft::ui::tile_grid::{CaptionPlace, Tile, TileGrid};
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_doc::Rgb;
use wordcraft_engine::cmd::lists::LEVELS;
use wordcraft_geom::Unit;

use super::dialogs_lists::{LevelForm, ListForm, STYLES, style_label};
use super::dialogs_para::{srgba, word};
use super::font::FontRequest;
use super::host::{Asks, ChildAnswer, WordForm, open_form};
use crate::WordApp;
use crate::colors::{AutoFace, ColorFieldEmpty, Palette, color_field};
use crate::ribbon::home::{ARROW_BULLET, BULLETS, paint_bullet};
use crate::widgets::font_box::{CatalogRef, font_picker};

/// A size as the size box writes it: 11, 10.5.
fn size_text(s: f32) -> String {
    if (s - s.round()).abs() < 0.01 { format!("{}", s.round() as i64) } else { format!("{s:.1}") }
}

/// One indent step for the Increase / Decrease Indent buttons: a quarter inch (18 pt).
const INDENT_STEP_PT: f32 = 18.0;

/// Opens Define New List Style (`defineListStyle`); `None` for another name.
pub(crate) fn open(app: &mut WordApp, name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    (name == "defineListStyle").then(|| open_form(app, parent, ListStyleForm::new(app)))
}

/// The Define New List Style form: the style's name and its nine levels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListStyleForm {
    pub name: String,
    /// The levels and the one formatting applies to (Define New Multilevel List's form).
    pub list: ListForm,
    /// Draft text of the Size combo box for the active level.
    #[serde(skip)]
    size_draft: String,
    /// Active level index that `size_draft` corresponds to.
    #[serde(skip)]
    size_draft_level: Option<usize>,
    /// Colour palette for the font colour dropdown, copied by `prepare`.
    #[serde(skip)]
    palette: Palette,
    /// Installed fonts catalog, copied by `prepare`.
    #[serde(skip)]
    catalog: CatalogRef,
    /// Font picker recent list and settings, copied by `prepare` and written back.
    #[serde(skip)]
    font_settings: FontPickerSettings,
    /// Display unit for the summary line, copied by `prepare`.
    #[serde(skip)]
    unit: Unit,
    /// Document paper colour, copied by `prepare`, for the Automatic font colour swatch.
    #[serde(skip)]
    paper: Option<Rgb>,
}

impl ListStyleForm {
    /// A new style: the first free name of Style1, Style2… and a new list style's levels.
    pub fn new(app: &WordApp) -> ListStyleForm {
        let styles = &app.session.doc.styles;
        let name = (1..=9999).map(|n| format!("Style{n}")).find(|n| styles.find(n).is_none()).unwrap_or_default();
        let list = ListForm::with_levels(app, &wordcraft_engine::cmd::lists::list_style_levels());
        let mut form = ListStyleForm { name, list, unit: app.session.units(), ..ListStyleForm::default() };
        form.sync_size_draft();
        form
    }

    /// `list.defineStyle` parameters.
    pub fn params(&self) -> Value {
        json!({"name": self.name.trim(), "levels": self.list.params()["levels"], "apply": true})
    }

    /// The level formatting applies to.
    fn level(&mut self) -> Option<&mut LevelForm> {
        let i = self.list.level.min(LEVELS - 1);
        self.list.levels.get_mut(i)
    }

    /// Refreshes `size_draft` from the active level's `size`.
    fn sync_size_draft(&mut self) {
        let i = self.list.level.min(LEVELS - 1);
        let s = self.list.levels.get(i).map_or(0.0, |l| l.size);
        self.size_draft = if s > 0.0 { size_text(s) } else { String::new() };
        self.size_draft_level = Some(i);
    }

    /// The level's settings in words, under the preview.
    pub fn description(&self) -> String {
        let i = self.list.level.min(LEVELS - 1);
        let Some(l) = self.list.levels.get(i) else { return String::new() };
        let style = STYLES.iter().find(|(f, _)| *f == l.format).map(|(_, s)| style_label(s).as_str().to_string()).unwrap_or_default();
        [
            crate::i18n::fmt(tl!("Level {n}"), &[("n", &(i + 1).to_string())]),
            style,
            format!("{} {}", tl!("Start at:"), l.start),
            format!("{} {}", tl!("Aligned at:"), self.unit.format(l.aligned_at)),
            format!("{} {}", tl!("Text indent at:"), self.unit.format(l.indent_at)),
        ]
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }

    /// Properties section (`Name:`, `Style type:`), sharing the outer `FieldGroup` so its labels
    /// line up with Formatting's `Start at:` and `Apply formatting to:`.
    fn properties_section(&mut self, ui: &mut Ui) {
        let type_entries = [Entry::new(0usize, word(tl!("List")))];
        Section::fixed(word(tl!("Properties"))).show(ui, |ui, _| {
            let name_label = word(tl!("Name:"));
            Field::new(name_label.clone()).id_salt("name").show(ui, |ui, _| {
                TextField::new(name_label.clone(), Bind::bound(&mut self.name)).limit(Some(253)).sizing(Sizing::FillWidth).show(ui);
            });
            let type_label = word(tl!("Style type:"));
            Field::new(type_label.clone()).id_salt("style-type").show(ui, |ui, _| {
                Select::new(type_label.clone(), Bind::given(0usize), &type_entries).sizing(Sizing::FillWidth).enabled(false).show(ui);
            });
        });
    }

    fn formatting_section(&mut self, ui: &mut Ui, asks: &mut Vec<Asks>) {
        let i = self.list.level.min(LEVELS - 1);
        if self.size_draft_level != Some(i) {
            self.sync_size_draft();
        }
        let level_name = |k: usize| word(crate::i18n::fmt(tl!("Level {n}"), &[("n", &(k + 1).to_string())]));
        let level_entries: Vec<Entry<usize>> = (0..LEVELS).map(|k| Entry::new(k, level_name(k))).collect();
        let size_entries: Vec<Entry<String>> = wordcraft_engine::cmd::format::SIZES
            .iter()
            .map(|s| {
                let s = size_text(*s);
                Entry::new(s.clone(), s)
            })
            .collect();
        let paper = self.paper.unwrap_or(Rgb(255, 255, 255));
        let auto_ink =
            if u32::from(paper.0) * 299 + u32::from(paper.1) * 587 + u32::from(paper.2) * 114 < 128_000 { Rgb(255, 255, 255) } else { Rgb(0, 0, 0) };

        Section::fixed(word(tl!("Formatting"))).show(ui, |ui, _| {
            if let Some(l) = self.list.levels.get_mut(i) {
                let start_label = word(tl!("Start at:"));
                let events = Field::new(start_label.clone())
                    .id_salt("start-at")
                    .show(ui, |ui, _| {
                        NumberField::new(start_label.clone(), Bind::given(Some(f64::from(l.start)))).range(0.0..=32_767.0).show(ui).edit.events
                    })
                    .inner
                    .unwrap_or_default();
                if let Some(v) = events.iter().filter_map(|e| e.value().copied().flatten()).next_back() {
                    l.start = v.round().clamp(0.0, 32_767.0) as u32;
                }
            }
            let apply_label = word(tl!("Apply formatting to:"));
            if let Some(chosen) = Field::new(apply_label.clone())
                .id_salt("apply-to")
                .show(ui, |ui, _| {
                    Select::new(apply_label.clone(), Bind::given(i), &level_entries).sizing(Sizing::FillWidth).show(ui).value().copied()
                })
                .inner
                .flatten()
                && chosen != self.list.level
            {
                self.list.level = chosen.min(LEVELS - 1);
                self.sync_size_draft();
            }

            let i = self.list.level.min(LEVELS - 1);
            let Self { list, size_draft, palette, catalog, font_settings, .. } = self;
            let Some(l) = list.levels.get_mut(i) else { return };

            // Row 1 (Word layout): Font, Size, borderless B / I / U, Font color.
            Row::new().gap(Gap::Inline).wrap(true).show(ui, |ui, _| {
                if let Some(catalog) = catalog.get() {
                    let actions = [word(tl!("Add Font…")), word(tl!("Load System Installed Fonts…"))];
                    craft::ui::runtime::env::with_env(
                        ui,
                        |overrides| {
                            overrides.values.set(ControlPlace::Ribbon);
                        },
                        |ui| {
                            let mut out =
                                font_picker(word(tl!("Font")), Bind::bound(&mut l.font), catalog, Bind::bound(&mut *font_settings), &actions, None)
                                    .show(ui);
                            crate::widgets::font_box::name_picked_face(&mut out, &mut l.font, catalog);
                            match out.action {
                                Some(0) => asks.push(Asks::Run("font.add".into(), json!({}))),
                                Some(1) => asks.push(Asks::Run("font.loadSystem".into(), json!({}))),
                                _ => {}
                            }
                        },
                    );
                }
                craft::ui::runtime::env::with_env(
                    ui,
                    |overrides| {
                        overrides.values.set(ControlPlace::Ribbon);
                    },
                    |ui| {
                        let before = size_draft.clone();
                        ComboBox::new(word(tl!("Font Size")), Bind::bound(size_draft), &size_entries).show(ui);
                        if *size_draft != before {
                            match size_draft.trim() {
                                "" => l.size = 0.0,
                                v => {
                                    if let Some(x) = v.parse::<f32>().ok().filter(|x| x.is_finite() && *x >= 1.0) {
                                        l.size = x.min(1638.0);
                                    }
                                }
                            }
                        }
                    },
                );
                Row::new().gap(Gap::Tight).show(ui, |ui, _| {
                    ToggleButton::new(word(tl!("Bold")), Bind::bound(&mut l.bold))
                        .icon(crate::icons::id("bold"))
                        .icon_only()
                        .tooltip(word(tl!("Bold")))
                        .show(ui);
                    ToggleButton::new(word(tl!("Italic")), Bind::bound(&mut l.italic))
                        .icon(crate::icons::id("italic"))
                        .icon_only()
                        .tooltip(word(tl!("Italic")))
                        .show(ui);
                    ToggleButton::new(word(tl!("Underline")), Bind::bound(&mut l.underline))
                        .icon(crate::icons::id("underline"))
                        .icon_only()
                        .tooltip(word(tl!("Underline")))
                        .show(ui);
                });
                let prev_color = l.color.clone();
                let empty = ColorFieldEmpty::Automatic { label: word(tl!("Automatic")), value: "", face: AutoFace::One(srgba(auto_ink)) };
                if color_field(ui, &word(tl!("Font color")), &mut l.color, &empty, palette).more_colors {
                    asks.push(Asks::Color { field: "color", current: Rgb::parse(&l.color), tab: ColorPickerTab::Standard });
                }
                if l.color != prev_color {
                    l.color_edited = true;
                }
            });

            // Row 2 (Word layout): borderless Numbering / Bullets, Number style + Bullet Library, Symbol, Picture, Outdent, Indent.
            Row::new().gap(Gap::Inline).wrap(true).show(ui, |ui, _| {
                let bullet = l.format == "bullet";
                Row::new().gap(Gap::Tight).show(ui, |ui, _| {
                    let mut is_num = !bullet;
                    ToggleButton::new(word(tl!("Numbering")), Bind::bound(&mut is_num))
                        .icon(crate::icons::id("numbering"))
                        .icon_only()
                        .tooltip(word(tl!("Numbering")))
                        .show(ui);
                    if is_num && bullet {
                        set_number(l, i, "decimal");
                    }
                    let mut is_bul = bullet;
                    ToggleButton::new(word(tl!("Bullets")), Bind::bound(&mut is_bul))
                        .icon(crate::icons::id("bullets"))
                        .icon_only()
                        .tooltip(word(tl!("Bullets")))
                        .show(ui);
                    if is_bul && !bullet {
                        set_bullet(l, "•");
                    }
                });

                // Number styles, then the Bullet Library as Home › Bullets shows it.
                let bullet = l.format == "bullet";
                let current = if bullet {
                    // The interface fonts have no ➢ (the tile draws it).
                    let c = if l.text == ARROW_BULLET { "" } else { l.text.as_str() };
                    word(format!("{c} {}", tl!("Bullet")).trim().to_string())
                } else {
                    style_label(STYLES.iter().find(|(k, _)| *k == l.format).map(|(_, s)| *s).unwrap_or(""))
                };
                let style_label_name = word(tl!("Number style for this level:"));
                let opener = Button::new(style_label_name.clone()).painted(current).trailing_icon(DisclosureGlyph::menu_button()).show(ui);
                Menu::new(style_label_name).opened_by(&opener, Trigger::Press).show(ui, |ui, cx| {
                    for (k, s) in STYLES.into_iter().filter(|(k, _)| *k != "bullet") {
                        if MenuItem::new(style_label(s)).check(l.format == k).show(ui).ran {
                            set_number(l, i, k);
                            cx.request_close();
                        }
                    }
                    Divider::horizontal().show(ui);
                    MenuItem::heading(tl!("Bullet Library").to_string()).show(ui);
                    let source = keyed(&BULLETS, |c| *c);
                    let out = TileGrid::new(tl!("Bullet Library").to_string())
                        .caption(CaptionPlace::None)
                        .select(SelectMode::None)
                        .activate(ActivateOn::Click)
                        .card_columns(BULLETS.len())
                        .thumb_size(ThumbSize::Small)
                        .natural_height(true)
                        .show_items(ui, &source, &mut |c, _| {
                            let c: &'static str = c;
                            Tile::new(c)
                                .thumb(ThumbAspect::SQUARE, move |cx, r| paint_bullet(cx, r, c))
                                .tooltip(crate::ribbon::insert::symbol_tip(c, ""))
                        });
                    for event in &out.response.events {
                        if let CollectionEvent::Activate(c) = event {
                            set_bullet(l, c);
                            cx.request_close();
                        }
                    }
                });

                // A bullet's symbol and picture bullets are not yet available here (disabled as in Word).
                Row::new().gap(Gap::Tight).show(ui, |ui, _| {
                    IconButton::new(crate::icons::spec("symbol")).label(word(tl!("Symbol"))).tooltip(word(tl!("Symbol"))).enabled(false).show(ui);
                    IconButton::new(crate::icons::spec("picture")).label(word(tl!("Picture"))).tooltip(word(tl!("Picture"))).enabled(false).show(ui);
                });

                Row::new().gap(Gap::Tight).show(ui, |ui, _| {
                    if IconButton::new(crate::icons::spec("outdent"))
                        .label(word(tl!("Decrease Indent")))
                        .tooltip(word(tl!("Decrease Indent")))
                        .show(ui)
                        .clicks
                        > 0
                    {
                        let by = INDENT_STEP_PT.min(l.aligned_at.max(0.0));
                        l.aligned_at -= by;
                        l.indent_at = (l.indent_at - by).max(0.0);
                    }
                    if IconButton::new(crate::icons::spec("indent"))
                        .label(word(tl!("Increase Indent")))
                        .tooltip(word(tl!("Increase Indent")))
                        .show(ui)
                        .clicks
                        > 0
                    {
                        l.aligned_at += INDENT_STEP_PT;
                        l.indent_at += INDENT_STEP_PT;
                    }
                });
            });

            self.list.preview_picture(ui);
            Text::new(Label::from(self.description())).role(TypeRole::Caption).show(ui);
        });
    }

    fn format_menu(&self, ui: &mut Ui, asks: &mut Vec<Asks>) {
        let opener = Button::new(word(tl!("Format"))).trailing_icon(DisclosureGlyph::menu_button()).show(ui);
        Menu::new(word(tl!("Format"))).opened_by(&opener, Trigger::Press).show(ui, |ui, _| {
            if MenuItem::new(word(tl!("Font…"))).show(ui).ran
                && let Some(l) = self.list.levels.get(self.list.level.min(LEVELS - 1))
            {
                asks.push(Asks::Font(FontRequest::props(l.props_for_font())));
            }
            // What a list style doesn't have, greyed out as in Word.
            for s in ["Paragraph…", "Tabs…", "Border…", "Language…", "Frame…"] {
                MenuItem::new(word(tl!(s))).enabled(false).show(ui);
            }
            if MenuItem::new(word(tl!("Numbering…"))).show(ui).ran {
                asks.push(Asks::Open(
                    "defineList".into(),
                    json!({
                        "forListStyle": true,
                        "levels": self.list.levels,
                        "level": self.list.level,
                    }),
                ));
            }
            // Keys for a style (#3910) and text effects for a list style: not yet.
            for s in ["Shortcut key…", "Text Effects…"] {
                MenuItem::new(word(tl!(s))).enabled(false).show(ui);
            }
        });
    }
}

impl WordForm for ListStyleForm {
    fn key(&self) -> &'static str {
        "defineListStyle"
    }

    fn title(&self) -> Label {
        word(tl!("Define New List Style"))
    }

    fn prepare(&mut self, app: &WordApp) {
        self.palette = Palette::of(app);
        self.catalog = CatalogRef(Some(app.font_catalog()));
        self.font_settings = app.font_picker_settings();
        self.unit = app.session.units();
        self.paper = Some(app.session.doc.settings.page_color.unwrap_or(Rgb(255, 255, 255)));
    }

    fn write_back(&self, app: &mut WordApp) {
        app.set_font_picker_settings(self.font_settings.clone());
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        // One FieldGroup spanning Properties and Formatting so both sections share one label column.
        FieldGroup::new(word(tl!("Define New List Style"))).show(ui, |ui, _| {
            self.properties_section(ui);
            self.formatting_section(ui, asks);
        });
        let mut here = true;
        RadioGroup::new(word(tl!("Save to")), Bind::bound(&mut here)).show(ui, |ui, _| {
            Row::new().gap(Gap::Section).wrap(true).show(ui, |ui, _| {
                Radio::new(true).label(word(tl!("Only in this document"))).show(ui);
                Radio::new(false).label(word(tl!("New documents based on this template"))).enabled(false).show(ui);
            });
        });
        true
    }

    fn has_footer_extra(&self) -> bool {
        true
    }

    fn footer_extra(&self, ui: &mut Ui, asks: &mut Vec<Asks>) {
        self.format_menu(ui, asks);
    }

    fn check(&self, _app: &WordApp) -> Result<(), Label> {
        if self.name.trim().is_empty() {
            return Err(word(tl!("Type a name for the style.")));
        }
        Ok(())
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("list.defineStyle".into(), self.params())]
    }

    fn answer(&mut self, answer: ChildAnswer) {
        match answer {
            ChildAnswer::Font(font_answer) => {
                if let Some(l) = self.level() {
                    l.apply_font_answer(&font_answer);
                }
                self.sync_size_draft();
            }
            ChildAnswer::Color { field: "color", hex } => {
                if let Some(l) = self.level() {
                    l.color = hex;
                    l.color_edited = true;
                }
            }
            ChildAnswer::Form { key, value } if key == "defineList" => {
                if let Ok(form) = serde_json::from_value::<ListForm>(value) {
                    self.list.levels = form.levels;
                    self.list.level = form.level.min(LEVELS - 1);
                    self.sync_size_draft();
                }
            }
            _ => {}
        }
    }
}

/// The font Home › Bullets gives bullet `c`.
fn bullet_font(c: &str) -> String {
    let kind = wordcraft_doc::ListKind::parse(c).unwrap_or(wordcraft_doc::ListKind::Bullet);
    wordcraft_doc::numbering::levels_for(kind).first().and_then(|x| x.chr.font.clone()).unwrap_or_default()
}

/// Make `l` a bullet level showing `c`, in the font Home › Bullets gives that bullet.
fn set_bullet(l: &mut LevelForm, c: &str) {
    if l.format != "bullet" && l.format != "none" && !l.text.is_empty() {
        l.saved_text = Some(l.text.clone());
    }
    l.format = "bullet".into();
    l.text = c.to_string();
    l.font = bullet_font(c);
}

/// Make level `i` (`l`) number in `format`: a bullet's font goes if it came from [`set_bullet`],
/// `"none"` clears the number template so no stray punctuation (like `)`) renders, and picking a
/// numbered style restores the saved template or `%n)`.
fn set_number(l: &mut LevelForm, i: usize, format: &str) {
    if l.format == "bullet" && l.font == bullet_font(&l.text) {
        l.font.clear();
    }
    if format == "none" {
        if l.format != "bullet" && l.format != "none" && !l.text.is_empty() {
            l.saved_text = Some(l.text.clone());
        }
        l.text.clear();
    } else if l.format == "bullet" || l.format == "none" || !l.text.contains('%') {
        l.text = l.saved_text.take().filter(|t| t.contains('%')).unwrap_or_else(|| format!("%{})", i + 1));
    }
    l.format = format.to_string();
}

#[cfg(test)]
mod tests {
    use craft::ui::dialog::DialogId;
    use egui_kittest::kittest::{NodeT, Queryable};
    use serde_json::{Value, json};
    use wordcraft_engine::Session;

    use super::{ListStyleForm, set_bullet, set_number};
    use crate::dialogs::dialogs_lists::ListForm;
    use crate::dialogs::font::FontForm;
    use crate::dialogs::host::FormHost;
    use crate::dialogs::host::testing::{confirm, harness};
    use crate::ribbon::home::BULLETS;
    use crate::{Services, WordApp};

    fn app() -> WordApp {
        WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default())
    }

    fn opened(app: &WordApp, key: &str) -> DialogId {
        app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(key)).map(|d| d.id).expect(key)
    }

    fn form(app: &WordApp, id: DialogId) -> &ListStyleForm {
        app.dialog_host.get_by_id::<FormHost<ListStyleForm>>(id).unwrap().form()
    }

    fn form_mut(app: &mut WordApp, id: DialogId) -> &mut ListStyleForm {
        app.dialog_host.get_mut_by_id::<FormHost<ListStyleForm>>(id).unwrap().form_mut()
    }

    fn click_visible(h: &mut egui_kittest::Harness<'_, WordApp>, label: &str) {
        h.query_all_by_label(label).find(|n| !n.accesskit_node().is_hidden() && !n.accesskit_node().is_disabled()).expect(label).click();
    }

    /// #3805: Define New List Style opens from its command without settings, named Style1 with the
    /// levels `1)`, `a)`, `i)`; the formatting row changes the active level; OK makes the style
    /// and numbers the paragraph with it; the next dialog takes the first free StyleN name.
    #[test]
    fn define_new_list_style_dialog_makes_a_style_and_applies_it() {
        let mut a = app();
        a.run("text.insert", json!({"text": "Mix the clay"})).unwrap();
        let mut h = harness(a);
        assert_eq!(h.state_mut().run("list.defineStyle", json!({})).unwrap(), json!({"pending": "defineListStyle"}));
        let id = opened(h.state(), "defineListStyle");
        h.run_steps(2);
        {
            let f = form(h.state(), id);
            assert_eq!(f.name, "Style1");
            assert_eq!((f.list.sample(0), f.list.sample(1), f.list.sample(3)), ("1)".to_string(), "a)".to_string(), "(1)".to_string()));
        }
        form_mut(h.state_mut(), id).name = "Steps".into();
        h.run_steps(2);
        click_visible(&mut h, "Bold");
        h.run_steps(2);
        assert!(form(h.state(), id).list.levels[0].bold);
        click_visible(&mut h, "Bullets");
        h.run_steps(2);
        {
            let l = &form(h.state(), id).list.levels[0];
            assert_eq!((l.format.as_str(), l.text.as_str()), ("bullet", "•"));
        }
        click_visible(&mut h, "Numbering");
        h.run_steps(2);
        assert_eq!(form(h.state(), id).list.sample(0), "1)");
        // Increase Indent moves the level a quarter inch (18 pt) in.
        let before = form(h.state(), id).list.levels[0].indent_at;
        click_visible(&mut h, "Increase Indent");
        h.run_steps(2);
        assert!((form(h.state(), id).list.levels[0].indent_at - before - 18.0).abs() < 0.01);
        assert!(form(h.state(), id).description().contains("Level 1"));

        confirm(&mut h, id);
        assert!(h.state().dialog_host.open_dialogs().is_empty(), "OK closes");
        let a = h.state_mut();
        let style_id = a.session.doc.styles.find("Steps").map(|st| st.id.clone()).expect("the style");
        let def = a.session.doc.numbering.style_definition(&style_id).expect("its definition");
        assert_eq!(def.levels[0].chr.bold, Some(true));
        let num = a.session.doc.body.iter().filter_map(|b| b.as_para()).next().and_then(|p| p.props.numbering).map(|n| n.num).unwrap();
        assert_eq!(a.session.doc.numbering.abstract_of(num).and_then(|x| x.num_style_link.clone()), Some(style_id));
        // The next one is named after the first free StyleN (still Style1 since Steps took another name).
        a.run("ui.dialog", json!({"name": "defineListStyle"})).unwrap();
        let next = opened(a, "defineListStyle");
        assert_eq!(form(a, next).name, "Style1");
    }

    /// #3805: OK with a name in use or no name keeps the dialog open and adds nothing; Cancel adds
    /// nothing.
    #[test]
    fn define_new_list_style_dialog_refuses_a_taken_name() {
        let mut h = harness(app());
        let styles = h.state().session.doc.styles.styles.len();
        h.state_mut().run("list.defineStyle", json!({})).unwrap();
        let id = opened(h.state(), "defineListStyle");
        form_mut(h.state_mut(), id).name = "Heading 1".into();
        h.run_steps(2);
        confirm(&mut h, id);
        assert!(h.state().dialog_host.get_by_id::<FormHost<ListStyleForm>>(id).is_some(), "still open on duplicate name");
        form_mut(h.state_mut(), id).name = "  ".into();
        h.run_steps(2);
        confirm(&mut h, id);
        assert!(h.state().dialog_host.get_by_id::<FormHost<ListStyleForm>>(id).is_some(), "still open on blank name");
        click_visible(&mut h, "Cancel");
        h.run_steps(3);
        assert!(h.state().dialog_host.open_dialogs().is_empty());
        assert_eq!(h.state().session.doc.styles.styles.len(), styles);
    }

    /// #3805: Format › Numbering… opens Define New Multilevel List over this dialog; its OK mails
    /// the edited levels back without closing Define New List Style.
    #[test]
    fn format_numbering_edits_the_style_levels() {
        let mut h = harness(app());
        h.state_mut().run("list.defineStyle", json!({})).unwrap();
        let id = opened(h.state(), "defineListStyle");
        h.run_steps(2);
        click_visible(&mut h, "Format");
        h.run_steps(2);
        click_visible(&mut h, "Numbering…");
        h.run_steps(3);
        let child = opened(h.state(), "defineList");
        h.state_mut().dialog_host.get_mut_by_id::<FormHost<ListForm>>(child).unwrap().form_mut().levels[0].text = "Step %1:".into();
        h.run_steps(2);
        confirm(&mut h, child);
        assert!(h.state().dialog_host.get_by_id::<FormHost<ListForm>>(child).is_none(), "child closed");
        assert!(h.state().dialog_host.get_by_id::<FormHost<ListStyleForm>>(id).is_some(), "parent stays open");
        assert_eq!(form(h.state(), id).list.sample(0), "Step 1:");
    }

    /// #3805: Format › Font… preserves full character properties (strike, caps, smallCaps,
    /// spacing, kern, size, underline, color) onto the created list style.
    #[test]
    fn format_font_preserves_full_char_props() {
        let mut a = app();
        a.run("text.insert", json!({"text": "Step one"})).unwrap();
        let mut h = harness(a);
        h.state_mut().run("list.defineStyle", json!({})).unwrap();
        let id = opened(h.state(), "defineListStyle");
        form_mut(h.state_mut(), id).name = "Styled".into();
        h.run_steps(2);
        click_visible(&mut h, "Format");
        h.run_steps(2);
        click_visible(&mut h, "Font…");
        h.run_steps(3);
        let font_id = opened(h.state(), "font");
        {
            let f = h.state_mut().dialog_host.get_mut_by_id::<FormHost<FontForm>>(font_id).unwrap().form_mut();
            f.size = Some(14.0);
            f.underline = true;
            f.strike = true;
            f.caps = true;
            f.spacing = Some(2.0);
            f.kern = Some(true);
            f.kern_at = Some(12.0);
            f.color = "2B579A".into();
        }
        h.run_steps(2);
        confirm(&mut h, font_id);
        assert!(h.state().dialog_host.get_by_id::<FormHost<FontForm>>(font_id).is_none());
        confirm(&mut h, id);
        assert!(h.state().dialog_host.open_dialogs().is_empty());
        let style_id = h.state().session.doc.styles.find("Styled").map(|st| st.id.clone()).expect("style");
        let chr = &h.state().session.doc.numbering.style_definition(&style_id).unwrap().levels[0].chr;
        assert_eq!(chr.size, Some(14.0));
        assert_eq!(chr.underline, Some(wordcraft_doc::props::Underline::Single));
        assert_eq!(chr.strike, Some(true));
        assert_eq!(chr.caps, Some(true));
        assert_eq!(chr.spacing, Some(2.0));
        assert_eq!(chr.kern, Some(12.0));
        assert_eq!(chr.color, Some(wordcraft_doc::props::TextColor::Rgb(wordcraft_doc::Rgb(0x2B, 0x57, 0x9A))));
    }

    /// #3805: picking None clears the placeholder so no stray `)` renders, and switching back to a
    /// number style restores the previous template.
    #[test]
    fn none_clears_placeholder_and_restores_on_number_style() {
        let a = app();
        let mut form = ListStyleForm::new(&a);
        form.list.levels[0].text = "Step %1:".into();
        set_number(&mut form.list.levels[0], 0, "none");
        assert_eq!(form.list.levels[0].format, "none");
        assert_eq!(form.list.levels[0].text, "");
        assert_eq!(form.list.sample(0), "");
        set_number(&mut form.list.levels[0], 0, "upperRoman");
        assert_eq!(form.list.levels[0].format, "upperRoman");
        assert_eq!(form.list.levels[0].text, "Step %1:");
        assert_eq!(form.list.sample(0), "Step I:");
    }

    /// #3805: the number style list ends with the Bullet Library of Home › Bullets; a bullet from
    /// it takes the font that menu gives it, and a number style after it puts the number back.
    #[test]
    fn a_bullet_from_the_library_takes_its_font() {
        let a = app();
        let mut form = ListStyleForm::new(&a);
        let l = &mut form.list.levels[0];
        for c in BULLETS {
            set_bullet(l, c);
            let want = wordcraft_doc::numbering::levels_for(wordcraft_doc::ListKind::parse(c).unwrap())[0].chr.font.clone().unwrap_or_default();
            assert_eq!((l.format.as_str(), l.text.as_str(), l.font.as_str()), ("bullet", c, want.as_str()));
        }
        assert_eq!(form.list.sample(0), "–");
        let params = form.params();
        assert_eq!(params["levels"][0]["format"], "bullet");
        assert_eq!(params["levels"][0]["text"], "–");
        set_number(&mut form.list.levels[0], 0, "upperRoman");
        assert_eq!(form.list.levels[0].font, "");
        assert_eq!(form.list.sample(0), "I)");
        assert_eq!(form.params()["levels"][0]["font"], Value::Null);
    }
}
