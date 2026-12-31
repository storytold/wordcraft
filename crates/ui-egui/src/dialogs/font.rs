//! The Font dialog (Home › Font): the character formatting of the selection, and the font of Define
//! New Bullet's bullet. The form is a [`WordForm`]; OK runs one `format.set` with only what the user
//! changed (and `format.underlineColor` before it for an underline set back to Automatic), or hands the form back to Define New Bullet when it was opened from there.

use craft::behavior::{ColumnWidth, Mixed};
use craft::font_manager::picker::FontPickerSettings;
use craft::ui::choice::Checkbox;
use craft::ui::contract::Entry;
use craft::ui::contract::{Bind, Pad, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, dialog_id};
use craft::ui::display::{Picture, PictureSize, Text};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Label, UnitKind};
use craft::ui::sections::{DialogRole, FooterButton, GroupBox};
use craft::ui::style::SurfaceKind;
use craft::ui::text::NumberField;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_doc::Rgb;
use wordcraft_doc::props::{CharProps, TextColor, Underline, VertAlign};

use super::dialogs_bullet::DefineBulletForm;
use super::host::{Asks, ChildAnswer, Filed, WordForm, open_form};
use super::set_default::{self, SetDefaultForm};
use crate::WordApp;
use crate::colors::{AutoFace, ColorFieldEmpty, ColorFieldResponse, Palette, color_field};
use crate::widgets::font_box::{CatalogRef, font_picker};

/// The width of the sample; fixed, because sizing it from the dialog would grow the dialog frame by frame.
const SAMPLE_WIDTH: f32 = 300.0;
const SAMPLE_HEIGHT: f32 = 56.0;

/// The Font dialog's fields.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct FontForm {
    /// The Latin text font as the box shows it.
    pub font: String,
    /// The Asian text font as the box shows it.
    pub font_ea: String,
    /// Whether the Asian text font box is shown.
    pub asian: bool,
    /// The size in points; `None` leaves it as it is.
    pub size: Option<f64>,
    pub bold: bool,
    pub italic: bool,
    /// Underline style: its `w:u` name ("none", "words", "double"…), or "" while the selected text mixes styles.
    pub underline: String,
    /// Underline color: "auto" or RRGGBB, or "" while the selected text differs.
    pub underline_color: String,
    pub strike: bool,
    pub double_strike: bool,
    pub sup: bool,
    pub sub: bool,
    pub small_caps: bool,
    pub caps: bool,
    pub hidden: bool,
    /// `RRGGBB`, `auto`, or empty when the selection's colours differ.
    pub color: String,
    pub spacing: Option<f64>,
    /// Kerning for fonts: `None` when the selection differs, shown neither on nor off.
    pub kern: Option<bool>,
    /// The Points-and-above size of kerning.
    pub kern_at: Option<f64>,
    /// Formatting Define New Bullet's bullet: OK hands the form back and formats no text.
    pub for_bullet: bool,
    /// The fonts as they stood when the dialog opened, to tell a changed font box.
    #[serde(skip)]
    font_was: String,
    /// The properties the fields stood for at opening: OK sends only what the user changed.
    #[serde(skip)]
    start: serde_json::Map<String, Value>,
    /// Each box's font at opening, as shown and as stored (the Latin box, then the Asian one): a box left as it
    /// opened stands for the font it opened with, whatever fonts are added or removed while the dialog is open.
    #[serde(skip)]
    opened_as: [(String, String); 2],
    /// Shown name to stored (English) name, for the fonts whose two differ.
    #[serde(skip)]
    names: Vec<(String, String)>,
    #[serde(skip)]
    paper: Option<Rgb>,
    #[serde(skip)]
    dark: bool,
    /// The colour field's theme and recent colours, filled by `prepare`.
    // PLAN: assumed `Palette: Clone + Default + PartialEq` (ribbon-w11, dg.A5)
    #[serde(skip)]
    palette: Palette,
    #[serde(skip)]
    catalog: CatalogRef,
    #[serde(skip)]
    settings: FontPickerSettings,
    /// The missing-font notes beside the two boxes for the fonts currently in them.
    #[serde(skip)]
    shown_as: Option<String>,
    #[serde(skip)]
    shown_as_ea: Option<String>,
    /// The `(font, font_ea, font_gen)` that `shown_as` and `shown_as_ea` were computed for.
    #[serde(skip)]
    notes_for: Option<(String, String, u64)>,
    /// Set As Default's question was answered: Font closes, as Word's does (#4237).
    #[serde(skip)]
    default_saved: bool,
}

/// What opens the Font dialog over another dialog.
pub(crate) struct FontRequest {
    bullet: Option<DefineBulletForm>,
}

impl FontRequest {
    /// Font… of Define New Bullet: the dialog opens on the bullet's font, size, bold, italic and colour.
    pub(crate) fn bullet(form: DefineBulletForm) -> FontRequest {
        FontRequest { bullet: Some(form) }
    }

    /// The form the request opens with.
    // PLAN: dialogs-w13's `Asks::Font` opening calls `req.into_form(app)`: a bullet's form cannot be built without the app.
    pub(crate) fn into_form(self, app: &mut WordApp) -> FontForm {
        let mut form = FontForm::read(app);
        if let Some(bullet) = self.bullet {
            if !bullet.font.is_empty() {
                form.font = app.previews.font_shown(&bullet.font);
                form.font_was = form.font.clone();
            }
            form.size = bullet.size.trim().parse::<f64>().ok();
            form.bold = bullet.bold;
            form.italic = bullet.italic;
            form.color = bullet.color;
            form.for_bullet = true;
            form.opened();
            // Treat bullet-font initialization as initial dialog open so sync_notes does not announce (#9671).
            form.notes_for = None;
            form.sync_notes(app);
        }
        form
    }
}

/// The preview's size: the Size box's points between 6 and 72, else 12.
fn preview_size(size: Option<f64>) -> f32 {
    size.map(|pt| pt as f32).filter(|pt| pt.is_finite()).unwrap_or(12.0).clamp(6.0, 72.0)
}

/// The underline style named `name` (its `w:u` name), if any.
pub(super) fn underline_style(name: &str) -> Option<Underline> {
    Underline::ALL.into_iter().find(|u| u.ooxml() == name)
}

/// The Underline style box's entries, in Word's order: (none), Words only, then the lines.
pub(super) const UNDERLINE_STYLES: [(&str, &str); 11] = [
    ("none", "(none)"),
    ("words", "Words only"),
    ("single", "Single"),
    ("double", "Double"),
    ("thick", "Thick"),
    ("dotted", "Dotted"),
    ("dash", "Dashed"),
    ("dotDash", "Dot dash"),
    ("dotDotDash", "Dot dot dash"),
    ("wave", "Wave"),
    ("wavyDouble", "Double wave"),
];

/// Whether automatic text on `paper` is white.
fn dark_paper(paper: Rgb) -> bool {
    u32::from(paper.0) * 299 + u32::from(paper.1) * 587 + u32::from(paper.2) * 114 < 128_000
}

/// The sample's character properties: the dialog's fields as the document reads them.
fn font_sample_props(form: &FontForm, paper: Rgb) -> CharProps {
    let font = form.stored(form.font.trim());
    let (size, color, spacing) = (form.size, form.color.as_str(), form.spacing.unwrap_or(0.0) as f32);
    let (bold, italic, strike) = (form.bold, form.italic, form.strike);
    let (small_caps, caps, hidden) = (form.small_caps, form.caps, form.hidden);
    // Automatic text is black, or white on a dark page.
    let auto = if dark_paper(paper) { 255 } else { 0 };
    let ink = Rgb::parse(color).unwrap_or(Rgb(auto, auto, auto));
    // A hidden run is dotted, as Word draws hidden text when it is shown.
    // A blank style box (mixed styles) draws no line; (none) on hidden text keeps the dots.
    let line = match underline_style(&form.underline) {
        Some(u) if u != Underline::None => u,
        _ if hidden => Underline::Dotted,
        _ => Underline::None,
    };
    CharProps {
        font: Some(font.to_string()),
        size: Some(preview_size(size).min(40.0)),
        bold: Some(bold),
        italic: Some(italic),
        underline: Some(line),
        underline_color: Rgb::parse(&form.underline_color),
        strike: Some(strike),
        double_strike: Some(form.double_strike),
        color: Some(TextColor::Rgb(ink)),
        caps: Some(caps),
        small_caps: Some(small_caps),
        spacing: Some(spacing),
        ..Default::default()
    }
}

/// Is `c` Chinese, Japanese or Korean text (ideographs, kana, Hangul, CJK punctuation, fullwidth
/// forms)?
pub(super) fn east_asian_char(c: char) -> bool {
    matches!(u32::from(c), 0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

impl FontForm {
    /// The fields as the selection stands: its formatting, the fonts as the boxes show them, and what the
    /// body needs of the app (catalog, stored names, paper), so the body never reads the app.
    pub(crate) fn read(app: &mut WordApp) -> FontForm {
        let st = app.session.run("format.state", &json!({})).unwrap_or_default();
        let s = |k: &str| st.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let b = |k: &str| st.get(k).and_then(Value::as_bool).unwrap_or(false);
        let named_east_asian = b("namedEastAsianFont");
        let font = app.previews.font_shown(&s("font"));
        let font_ea = app.previews.font_shown(&s("fontEastAsia"));
        let lang = crate::i18n::current().code();
        let text = app.session.selected_text();
        let text = if text.is_empty() {
            app.session.doc.para_at(&app.session.sel.focus).map(|p| p.plain_text().to_string()).unwrap_or_default()
        } else {
            text
        };
        let asian = ["zh", "ja", "ko"].iter().any(|l| lang.starts_with(l)) || named_east_asian || text.chars().any(east_asian_char);
        let kern = st.get("kern").and_then(Value::as_f64);
        let (_, names) = Self::read_names(app);
        let mut form = FontForm {
            font_was: font.clone(),
            font,
            font_ea,
            asian,
            size: st.get("size").and_then(Value::as_f64),
            bold: b("bold"),
            italic: b("italic"),
            underline: s("underlineStyle"),
            underline_color: s("underlineColor"),
            strike: b("strike"),
            double_strike: b("doubleStrike"),
            sup: b("superscript"),
            sub: b("subscript"),
            small_caps: b("smallCaps"),
            caps: b("caps"),
            hidden: b("hidden"),
            color: s("color"),
            spacing: Some(st.get("spacing").and_then(Value::as_f64).unwrap_or(0.0)),
            kern: kern.map(|k| k > 0.0),
            kern_at: Some(kern.filter(|k| *k > 0.0).unwrap_or(12.0)),
            for_bullet: false,
            start: serde_json::Map::new(),
            names,
            paper: Some(app.session.doc.settings.page_color.unwrap_or(Rgb(255, 255, 255))),
            dark: app.session.view.dark_mode,
            ..FontForm::default()
        };
        form.opened();
        form.sync_notes(app);
        form
    }

    /// Takes the fields as the dialog opens on them: OK sends only what the user changes from here.
    fn opened(&mut self) {
        self.opened_as = [self.font.trim(), self.font_ea.trim()].map(|shown| (shown.to_string(), self.stored(shown)));
        self.start = self.props();
        // Text with no underline sends no underline colour; its Automatic is no change when a style is picked. An empty
        // colour is a mixed one, so Automatic is a change there.
        if self.underline_color.eq_ignore_ascii_case("auto") {
            self.start.entry("underlineColor").or_insert_with(|| json!("auto"));
        }
    }

    fn read_names(app: &mut WordApp) -> (Vec<String>, Vec<(String, String)>) {
        let mut names = Vec::new();
        let listed: Vec<String> = app.previews.families().into_iter().chain(app.previews.east_asian_families()).collect();
        for shown in &listed {
            let stored = app.previews.font_stored(shown);
            if stored != *shown {
                names.push((shown.clone(), stored));
            }
        }
        (listed, names)
    }

    /// Recomputes the missing-font notes when either font box or the font database changes.
    fn sync_notes(&mut self, app: &mut WordApp) {
        let font_gen = wordcraft_fonts::FontDb::global().generation();
        if self.notes_for.as_ref().is_some_and(|(f, ea, g)| f == &self.font && ea == &self.font_ea && *g == font_gen) {
            return;
        }
        if self.notes_for.as_ref().is_some_and(|(_, _, g)| *g != font_gen) {
            let (listed, refreshed) = Self::read_names(app);
            // Drop stale mappings when the shown name is now installed as its own stored name,
            // while keeping mappings for localized fonts that are no longer installed.
            self.names.retain(|(shown, _)| !listed.iter().any(|l| l == shown) || app.previews.font_stored(shown) != *shown);
            for (shown, stored) in refreshed {
                if let Some(existing) = self.names.iter_mut().find(|(s, _)| s == &shown) {
                    existing.1 = stored;
                } else {
                    self.names.push((shown, stored));
                }
            }
        }
        let prev_names = self.notes_for.as_ref().map(|(f, ea, _)| (f.trim().to_string(), ea.trim().to_string()));
        let prev_font = self.shown_as.clone();
        let prev_ea = self.shown_as_ea.clone();
        let stored_font = self.box_stored(0, self.font.trim());
        let stored_ea = self.box_stored(1, self.font_ea.trim());
        let next_font = app.font_dialog_warning(&stored_font);
        let next_ea = app.east_asian_font_box_warning(&stored_ea, &stored_font);
        if let Some((prev_name_font, prev_name_ea)) = prev_names {
            let words = app.host.words().set::<craft::font_manager::missing::MissingFontsWords>();
            let mut notes = Vec::new();
            for (family, prev_family, prev, next) in [
                (self.font_ea.trim(), prev_name_ea.as_str(), &prev_ea, &next_ea),
                (self.font.trim(), prev_name_font.as_str(), &prev_font, &next_font),
            ] {
                if (family != prev_family || next != prev)
                    && let Some(face) = next
                {
                    // The note the font box shows: the missing-font sentence, then the advice for its Add Font… row.
                    notes.push(format!("{} {}", words.shown_as.fill(&[("family", family), ("face", face)]), words.add_font.as_str()));
                }
            }
            if !notes.is_empty() {
                crate::announce::say(app, notes.join(" "));
            }
        }
        self.shown_as = next_font;
        self.shown_as_ea = next_ea;
        self.notes_for = Some((self.font.clone(), self.font_ea.clone(), font_gen));
    }

    #[cfg(test)]
    pub(super) fn shown_as(&self) -> Option<&str> {
        self.shown_as.as_deref()
    }

    #[cfg(test)]
    pub(super) fn shown_as_ea(&self) -> Option<&str> {
        self.shown_as_ea.as_deref()
    }

    /// The stored (English) name of a font as the box shows it.
    fn stored(&self, shown: &str) -> String {
        self.names.iter().find(|(s, _)| s == shown).map_or_else(|| shown.to_string(), |(_, stored)| stored.clone())
    }

    /// The stored name of `shown` in a font box (`slot` 0 the Latin box, 1 the Asian one): the font the box opened
    /// with while it still shows it, so a font added or removed meanwhile never changes a font the user left alone.
    fn box_stored(&self, slot: usize, shown: &str) -> String {
        match &self.opened_as[slot] {
            (was, stored) if was == shown => stored.clone(),
            _ => self.stored(shown),
        }
    }

    /// Shows the Latin font box on a font by its name in the interface language (宋体 for SimSun), as the dialog
    /// opens.
    #[cfg(test)]
    pub(super) fn open_on_localized(&mut self, shown: &str, stored: &str) {
        self.names.push((shown.to_string(), stored.to_string()));
        self.font = shown.to_string();
        self.font_was = self.font.clone();
        self.opened();
    }

    /// The font to hand back to Define New Bullet: its stored name, and only when the user changed the box,
    /// so a bullet in the text's font keeps following the text.
    pub(crate) fn bullet_font(&self) -> Option<String> {
        (self.font.trim() != self.font_was.trim()).then(|| self.stored(self.font.trim()))
    }

    /// The character properties the fields stand for, fonts by their stored names.
    fn props(&self) -> serde_json::Map<String, Value> {
        let mut props = serde_json::Map::new();
        props.insert("bold".into(), json!(self.bold));
        props.insert("italic".into(), json!(self.italic));
        props.insert("strike".into(), json!(self.strike));
        props.insert("doubleStrike".into(), json!(self.double_strike));
        // A blank style box (the selection mixes styles) sends no style, so each run keeps its own;
        // the colour goes with a style that draws a line, or with the blank box (the field is
        // enabled then, as in Word).
        let style = underline_style(&self.underline);
        if let Some(u) = style {
            props.insert("underline".into(), json!(u.ooxml()));
        }
        if style != Some(Underline::None) {
            if let Some(c) = Rgb::parse(&self.underline_color) {
                props.insert("underlineColor".into(), json!(c.hex()));
            } else if self.underline_color.eq_ignore_ascii_case("auto") {
                props.insert("underlineColor".into(), json!("auto"));
            }
        }
        let vert = if self.sup {
            "superscript"
        } else if self.sub {
            "subscript"
        } else {
            "baseline"
        };
        props.insert("vertAlign".into(), json!(vert));
        props.insert("smallCaps".into(), json!(self.small_caps));
        props.insert("caps".into(), json!(self.caps));
        props.insert("hidden".into(), json!(self.hidden));
        props.insert("spacing".into(), json!(self.spacing.unwrap_or(0.0)));
        match self.kern {
            Some(true) => {
                props.insert("kern".into(), json!(self.kern_at.unwrap_or(12.0).clamp(1.0, 1638.0)));
            }
            Some(false) => {
                props.insert("kern".into(), json!(0.0));
            }
            None => {}
        }
        if !self.font.trim().is_empty() {
            props.insert("font".into(), json!(self.box_stored(0, self.font.trim())));
        }
        if !self.font_ea.trim().is_empty() {
            props.insert("fontEa".into(), json!(self.box_stored(1, self.font_ea.trim())));
        }
        if let Some(s) = self.size {
            props.insert("size".into(), json!(s));
        }
        if let Some(c) = Rgb::parse(&self.color) {
            props.insert("color".into(), json!({"Rgb": [c.0, c.1, c.2]}));
        } else if self.color.eq_ignore_ascii_case("auto") {
            // Automatic, from the colour field's drop-down (#606).
            props.insert("color".into(), json!("Auto"));
        }
        props
    }
}

impl FontForm {
    /// Set As Default's properties (#4237): every field, as `format.setDefault` takes them, fonts by their stored
    /// names, the Latin font also for complex scripts.
    fn default_props(&self) -> serde_json::Map<String, Value> {
        let mut props = self.props();
        if let Some(f) = props.get("font").cloned() {
            props.insert("fontCs".into(), f);
        }
        props
    }

    /// Strikethrough was switched on. It and Double strikethrough exclude each other: the one just switched on wins,
    /// so text that already has both (from a file) keeps both until one is changed. The cleared one is sent even
    /// when its box was already empty: that is also how a selection with it on some of its text shows.
    fn strike_on(&mut self) {
        self.double_strike = false;
        self.start.remove("doubleStrike");
    }

    /// Double strikethrough was switched on: see [`strike_on`](Self::strike_on).
    fn double_strike_on(&mut self) {
        self.strike = false;
        self.start.remove("strike");
    }
}

/// The sample picture's key, naming everything the picture depends on.
fn sample_key(props: &CharProps, mark: Option<VertAlign>, paper: Rgb, dark: bool, ppp: f32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("fontsample:{props:?}:{mark:?}:{paper:?}:{dark}:{ppp}").hash(&mut h);
    h.finish()
}

/// The columns of the font rows: the labels, then the controls filling the rest.
const FONT_COLUMNS: [ColumnWidth; 2] = [ColumnWidth::Content, ColumnWidth::fill(1.0)];

/// The Effects check boxes, two to a line, each column as wide as its widest box and label (the old dialog's
/// table: Italic starts just past Superscript, not halfway across the box).
const EFFECT_COLUMNS: [ColumnWidth; 2] = [ColumnWidth::Content, ColumnWidth::Content];

/// One font box over `family` as two grid cells, its label and the box; the action rows (Add Font…, Load System
/// Installed Fonts…) file a run.
fn font_row(
    ui: &mut Ui,
    label: Label,
    family: &mut String,
    catalog: &CatalogRef,
    settings: &mut FontPickerSettings,
    shown_as: Option<&str>,
    asks: &mut Vec<Asks>,
) {
    // Before the catalog check, so the grid's columns stay in step without one.
    Text::new(label.clone()).show(ui);
    let Some(catalog) = catalog.get() else {
        Text::new(Label::from(family.clone())).show(ui);
        return;
    };
    let actions = [Label::from(tl!("Add Font…")), Label::from(tl!("Load System Installed Fonts…"))];
    let mut out = font_picker(label, Bind::bound(family), catalog, Bind::bound(settings), &actions, shown_as).show(ui);
    crate::widgets::font_box::name_picked_face(&mut out, family, catalog);
    match out.action {
        Some(0) => asks.push(Asks::Run("font.add".into(), json!({}))),
        Some(1) => asks.push(Asks::Run("font.loadSystem".into(), json!({}))),
        _ => {}
    }
}

/// A check box over `value`; true when this pass ticked or cleared it.
fn tick(ui: &mut Ui, value: &mut bool, label: &str) -> bool {
    match Checkbox::new(Bind::given(*value)).label(Label::from(label.to_owned())).show(ui).value().cloned() {
        Some(now) => {
            *value = now;
            true
        }
        None => false,
    }
}

impl WordForm for FontForm {
    fn key(&self) -> &'static str {
        "font"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Font"))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, asks: &mut Vec<Asks>) -> bool {
        let (was_font, was_ea) = (self.font.clone(), self.font_ea.clone());
        // The old dialog's three framed boxes: an untitled one of label and control rows (labels at the start, controls
        // in the second column), Effects as two columns of check boxes, and Preview.
        Stack::new().surface(SurfaceKind::Frame).pad(Pad::Regular).fill_width().show(ui, |ui, _| {
            Grid::new(&FONT_COLUMNS).fill_width().show(ui, |ui, _| {
                // Word's two font boxes when East Asian text is in use: the Asian text font, then the Latin one.
                if self.asian {
                    font_row(
                        ui,
                        Label::from(tl!("Asian text font:")),
                        &mut self.font_ea,
                        &self.catalog,
                        &mut self.settings,
                        self.shown_as_ea.as_deref(),
                        asks,
                    );
                }
                let latin = if self.asian { tl!("Latin text font:") } else { tl!("Font:") };
                font_row(ui, Label::from(latin), &mut self.font, &self.catalog, &mut self.settings, self.shown_as.as_deref(), asks);
                Text::new(Label::from(tl!("Size:"))).show(ui);
                NumberField::new(Label::from(tl!("Size:")), Bind::bound(&mut self.size)).unit_kind(UnitKind::Points).range(1.0..=1638.0).show(ui);
                Text::new(Label::from(tl!("Font color:"))).show(ui);
                let face = if dark_paper(self.paper.unwrap_or(Rgb(255, 255, 255))) {
                    craft::theme::Srgba::rgb(1.0, 1.0, 1.0)
                } else {
                    craft::theme::Srgba::rgb(0.0, 0.0, 0.0)
                };
                let empty = ColorFieldEmpty::Automatic { label: Label::from(tl!("Automatic")), value: "auto", face: AutoFace::One(face) };
                let out = color_field(ui, &Label::from(tl!("Font color:")), &mut self.color, &empty, &self.palette);
                if out.more_colors {
                    asks.push(Asks::Color { field: "color", current: Rgb::parse(&self.color), tab: craft::color_ui::ui::ColorPickerTab::Standard });
                }
                Text::new(Label::from(tl!("Underline style:"))).show(ui);
                let entries: Vec<Entry<usize>> =
                    UNDERLINE_STYLES.iter().enumerate().map(|(at, (_, l))| Entry::new(at, Label::from(tl!(l)))).collect();
                let current = UNDERLINE_STYLES.iter().position(|(v, _)| *v == self.underline);
                let shown = current.map_or(Mixed::Mixed, Mixed::Same);
                if let Some(at) = Select::new(Label::from(tl!("Underline style:")), Bind::given(shown), &entries).show(ui).value().copied() {
                    self.underline = UNDERLINE_STYLES[at].0.to_string();
                }
                Text::new(Label::from(tl!("Underline color:"))).show(ui);
                // Nothing to colour while there is no underline.
                let line_face = craft::theme::Srgba::rgb(0.0, 0.0, 0.0);
                let line_empty = ColorFieldEmpty::Automatic { label: Label::from(tl!("Automatic")), value: "auto", face: AutoFace::One(line_face) };
                let lined = self.underline != "none";
                // One grid cell (a Row, like the kerning size's), greyed inside it: a bare enabled scope would
                // take a cell of its own and push the rows after it out of step.
                let mut out = ColorFieldResponse::default();
                Row::new().show(ui, |ui, _| {
                    out = ui
                        .add_enabled_ui(lined, |ui| {
                            color_field(ui, &Label::from(tl!("Underline color:")), &mut self.underline_color, &line_empty, &self.palette)
                        })
                        .inner;
                });
                if out.more_colors {
                    asks.push(Asks::Color {
                        field: "underlineColor",
                        current: Rgb::parse(&self.underline_color),
                        tab: craft::color_ui::ui::ColorPickerTab::Standard,
                    });
                }
                Text::new(Label::from(tl!("Spacing (pt):"))).show(ui);
                NumberField::new(Label::from(tl!("Spacing (pt):")), Bind::bound(&mut self.spacing))
                    .unit_kind(UnitKind::Points)
                    .range(-20.0..=20.0)
                    .show(ui);
                // The check box takes the label column; its size and "Points and above" share the control column.
                // Text that differs shows the box off until it is ticked; OK then sets kerning for every run.
                let on = self.kern == Some(true);
                if let Some(now) = Checkbox::new(Bind::given(on)).label(Label::from(tl!("Kerning for fonts:"))).show(ui).value().cloned() {
                    self.kern = Some(now);
                }
                Row::new().show(ui, |ui, _| {
                    NumberField::new(Label::from(tl!("Points and above")), Bind::bound(&mut self.kern_at))
                        .unit_kind(UnitKind::Points)
                        .range(1.0..=1638.0)
                        .enabled(on)
                        .show(ui);
                    Text::new(Label::from(tl!("Points and above"))).enabled(on).show(ui);
                });
            });
        });
        GroupBox::new(Label::from(tl!("Effects")), None).show(ui, |ui, _| {
            Grid::new(&EFFECT_COLUMNS).fill_width().show(ui, |ui, _| {
                tick(ui, &mut self.bold, tl!("Bold"));
                tick(ui, &mut self.italic, tl!("Italic"));
                if tick(ui, &mut self.strike, tl!("Strikethrough")) && self.strike {
                    self.strike_on();
                }
                if tick(ui, &mut self.double_strike, tl!("Double strikethrough")) && self.double_strike {
                    self.double_strike_on();
                }
                // Superscript and Subscript exclude each other: the one just ticked wins.
                if tick(ui, &mut self.sup, tl!("Superscript")) && self.sup {
                    self.sub = false;
                }
                if tick(ui, &mut self.sub, tl!("Subscript")) && self.sub {
                    self.sup = false;
                }
                tick(ui, &mut self.small_caps, tl!("Small caps"));
                tick(ui, &mut self.caps, tl!("All caps"));
                tick(ui, &mut self.hidden, tl!("Hidden"));
            });
        });
        GroupBox::new(Label::from(tl!("Preview")), None).show(ui, |ui, _| {
            let paper = self.paper.unwrap_or(Rgb(255, 255, 255));
            let props = font_sample_props(self, paper);
            // A raised or lowered "2" follows the text when Superscript or Subscript is on.
            let mark = if self.sup {
                Some(VertAlign::Superscript)
            } else if self.sub {
                Some(VertAlign::Subscript)
            } else {
                None
            };
            let ppp = ui.ctx().pixels_per_point();
            let dark = self.dark;
            let key = sample_key(&props, mark, paper, dark, ppp);
            let maker = move || {
                crate::previews::font_sample(tl!("AaBbYyZz"), &props, mark, (SAMPLE_WIDTH, SAMPLE_HEIGHT, ppp), paper, dark)
                    .unwrap_or_else(|| egui::ColorImage::new([1, 1], vec![egui::Color32::TRANSPARENT]))
            };
            // The sample at its own size (rendered for the screen's density), in a frame, as the old dialog's page box.
            Stack::new().surface(SurfaceKind::Frame).pad(Pad::None).show(ui, |ui, _| {
                Picture::new(Label::from(tl!("Preview")), key, &maker)
                    .aspect(ThumbAspect::new(SAMPLE_WIDTH as u16, SAMPLE_HEIGHT as u16))
                    .extent(PictureSize::DevicePixels)
                    .show(ui);
            });
            if self.hidden {
                Text::new(Label::from(tl!("Hidden text is not shown unless you display it."))).show(ui);
            }
        });
        if self.font != was_font || self.font_ea != was_ea {
            ui.ctx().request_repaint();
        }
        true
    }

    /// A field set by automation leaves the opening state alone, so OK still sends only what changed; switching one
    /// strikethrough on clears the other, as its check box does.
    fn keep_on_set(&mut self, before: &Self) {
        self.font_was = before.font_was.clone();
        self.start = before.start.clone();
        self.opened_as = before.opened_as.clone();
        self.names = before.names.clone();
        if self.strike && !before.strike {
            self.strike_on();
        } else if self.double_strike && !before.double_strike {
            self.double_strike_on();
        }
    }

    fn commands(&self) -> Vec<(String, Value)> {
        if self.for_bullet {
            return Vec::new();
        }
        let mut changed: serde_json::Map<String, Value> = self.props().into_iter().filter(|(k, v)| self.start.get(k) != Some(v)).collect();
        // A changed Latin font also sets the complex-script one (Persian and Arabic text).
        if let Some(f) = changed.get("font").cloned() {
            changed.insert("fontCs".into(), f);
        }
        // Automatic underline colour drops the run's own colour, which `format.set` can't do: its own command,
        // in the same undo step (the host joins a dialog's commands).
        let auto_line = changed.get("underlineColor").and_then(Value::as_str) == Some("auto");
        if auto_line {
            changed.remove("underlineColor");
        }
        // `format.set` goes last, so Repeat (F4) repeats it.
        let mut commands = Vec::new();
        if auto_line {
            commands.push(("format.underlineColor".into(), json!({"color": "auto"})));
        }
        if !changed.is_empty() {
            commands.push(("format.set".into(), json!({"props": changed})));
        }
        commands
    }

    /// Set As Default asks this document only or all new ones, then sets every field (#4237); the Font dialog stays
    /// open under the question, and closes once the question is answered. Cancelling the question returns here.
    fn extra_buttons(&self) -> Vec<FooterButton> {
        if self.for_bullet {
            return Vec::new();
        }
        vec![FooterButton::new(Label::from(tl!("Set As Default").to_string()), DialogRole::Other).stays_open(true)]
    }

    fn applied(&mut self, app: &mut WordApp, filed: Filed, _outcome: Result<&[Value], &str>) {
        if matches!(filed, Filed::Extra(0)) {
            let form = SetDefaultForm::new(json!({"props": self.default_props()}));
            set_default::ask(app, dialog_id(self.key()), form);
        }
    }

    fn answer(&mut self, answer: ChildAnswer) {
        match answer {
            ChildAnswer::Color { field: "color", hex } => self.color = hex,
            ChildAnswer::Form { key, .. } if key == "setDefault" => self.default_saved = true,
            ChildAnswer::Color { field: "underlineColor", hex } => self.underline_color = hex,
            _ => {}
        }
    }

    fn prepare(&mut self, app: &WordApp) {
        // PLAN: assumed `WordApp::font_catalog`, `WordApp::font_picker_settings`, `Palette::of`, `CatalogRef` (ribbon-w11, S-L284)
        self.catalog = CatalogRef(Some(app.font_catalog()));
        self.settings = app.font_picker_settings();
        self.palette = Palette::of(app);
    }

    fn prepare_mut(&mut self, app: &mut WordApp) {
        if self.default_saved {
            app.dialog_host.close_by_id(dialog_id(self.key()));
        }
        self.prepare(app);
        self.sync_notes(app);
    }

    fn write_back(&self, app: &mut WordApp) {
        // PLAN: assumed `WordApp::set_font_picker_settings(&mut self, FontPickerSettings)` (ribbon-w11)
        app.set_font_picker_settings(self.settings.clone());
    }
}

/// Opens the Font dialog (name `font`).
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let form = FontForm::read(app);
    Some(open_form(app, parent, form))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_notes_preserves_initial_localized_name_mapping_when_font_db_changes() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
        let _ = app.run("select.all", json!({}));
        let _ = app.run("format.set", json!({"props": {"font": "SimSun", "fontCs": "SimSun"}}));

        let mut form = FontForm::read(&mut app);
        // Simulate localized font box showing "宋体" while `start` recorded "SimSun".
        form.font = "宋体".into();
        form.names.push(("宋体".into(), "SimSun".into()));
        form.start.insert("font".into(), json!("SimSun"));
        form.notes_for = Some(("宋体".into(), form.font_ea.clone(), wordcraft_fonts::FontDb::global().generation().wrapping_sub(1)));

        form.sync_notes(&mut app);

        assert_eq!(form.stored("宋体"), "SimSun", "existing localized-to-stored mapping must survive font list changes");
        assert!(form.commands().is_empty(), "confirming without edits must not emit format.set");

        // When a shown name is installed as its own stored name, any stale mapping to a different
        // stored name must be removed on font-db refresh.
        let installed = app.previews.families().into_iter().find(|f| app.previews.font_stored(f) == *f).expect("at least one identity-mapped family");
        form.names.push((installed.clone(), "StaleStoredName".into()));
        form.notes_for = Some((form.font.clone(), form.font_ea.clone(), wordcraft_fonts::FontDb::global().generation().wrapping_sub(1)));
        form.sync_notes(&mut app);
        assert_eq!(form.stored(&installed), installed, "stale mapping for an installed identity family must be removed");
        assert_eq!(form.stored("宋体"), "SimSun", "uninstalled localized mapping must still be retained");
    }

    #[test]
    fn sync_notes_and_props_use_box_stored_for_unedited_localized_font() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
        let installed = app
            .previews
            .families()
            .into_iter()
            .find(|f| app.previews.font_stored(f) == *f && app.font_dialog_warning(f).is_none())
            .expect("at least one installed identity-mapped family");
        let missing_stored = "MissingLocalizedTargetFont";
        assert!(app.font_dialog_warning(missing_stored).is_some(), "missing font must produce a warning");

        let mut form = FontForm::read(&mut app);
        form.open_on_localized(&installed, missing_stored);
        form.notes_for = Some((form.font.clone(), form.font_ea.clone(), wordcraft_fonts::FontDb::global().generation().wrapping_sub(1)));

        form.sync_notes(&mut app);

        assert_eq!(form.box_stored(0, form.font.trim()), missing_stored);
        assert_eq!(form.shown_as(), app.font_dialog_warning(missing_stored).as_deref());
    }

    #[test]
    fn bullet_font_request_does_not_announce_missing_note_on_open() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
        const MISSING: &str = "MissingBulletFontXyz";
        assert!(app.font_dialog_warning(MISSING).is_some(), "missing bullet font must produce a warning");

        let form = FontRequest::bullet(DefineBulletForm { font: MISSING.into(), ..Default::default() }).into_form(&mut app);

        assert_eq!(form.shown_as(), app.font_dialog_warning(MISSING).as_deref());
        assert!(app.announcement.is_none(), "opening Font from Define New Bullet must not announce");
    }
}
