//! Date & Time insertion dialog (Word-style format and language selection).
use craft::behavior::Mixed;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::field::DATE_FORMATS;
use super::{list_index, word};
use crate::WordApp;
use crate::dialogs::host::{Asks, Filed, WordForm};

const DAY_FIRST_DATE: &str = "dd/MM/yyyy";

const UK_DATE_FORMATS: &[&str] = &[
    DAY_FIRST_DATE,
    "dddd d MMMM yyyy",
    "d MMMM yyyy",
    "dd/MM/yy",
    "yyyy-MM-dd",
    "d MMM yyyy",
    "dd/MM/yyyy HH:mm",
    "dd/MM/yyyy HH:mm:ss",
    "HH:mm",
    "HH:mm:ss",
];

/// Predefined Portuguese (Brazil) date and time format pictures.
const PT_DATE_FORMATS: &[&str] = &[
    DAY_FIRST_DATE,
    "dddd, d 'de' MMMM 'de' yyyy",
    "d 'de' MMMM 'de' yyyy",
    "dd/MM/yy",
    "yyyy-MM-dd",
    "d-MMM-yy",
    "dd.MM.yyyy",
    "d MMMM yyyy",
    "MMM-yy",
    "dd/MM/yyyy HH:mm",
    "dd/MM/yyyy HH:mm:ss",
    "HH:mm",
    "HH:mm:ss",
];

/// Offer the day-first numeric picture in the English picker as well.
fn date_formats(language: &str) -> impl Iterator<Item = &'static str> + Clone + use<> {
    let (pictures, extra) = match language {
        "pt-BR" => (PT_DATE_FORMATS, None),
        "en-GB" => (UK_DATE_FORMATS, None),
        _ => (DATE_FORMATS, Some(DAY_FIRST_DATE)),
    };
    let (default, other) = pictures.split_at(1);
    default.iter().copied().chain(extra).chain(other.iter().copied())
}

/// Exact preset pictures are document data in the Date and Time dialog, not interface strings.
#[cfg(test)]
pub(crate) fn is_date_time_preset_picture(text: &str) -> bool {
    date_formats("en-US").chain(date_formats("en-GB")).chain(date_formats("pt-BR")).any(|picture| picture == text)
}

/// What the Date and Time preview list shows at the instant `unix`: document values, not
/// interface strings. The i18n audit recognizes these instead of treating month names, dates and
/// times as labels.
#[cfg(test)]
pub(crate) fn date_time_previews_at(unix: u64) -> impl Iterator<Item = String> {
    let offset = wordcraft_engine::cmd::local_offset_secs(unix);
    ["pt-BR", "en-US", "en-GB"].into_iter().flat_map(move |lang| {
        date_formats(lang).map(move |picture| wordcraft_engine::cmd::insert::format_date_at_in(picture, Some(lang), unix, offset))
    })
}

/// State of the Word-like Insert > Date & Time dialog.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DateTimeForm {
    /// Selected Word field picture, not a Rust strftime format.
    pub format: String,
    /// Language of the resulting text or DATE field.
    pub language: String,
    /// Whether to insert a refreshable field rather than fixed text.
    pub update: bool,
}
impl DateTimeForm {
    /// Restore a saved format/language or choose a sensible default for the UI language.
    pub fn new(app: &WordApp) -> Self {
        let language = if app.ui.date_time_language.is_empty() {
            if crate::i18n::current().code().to_ascii_lowercase().starts_with("pt") { "pt-BR" } else { "en-US" }.to_string()
        } else if app.ui.date_time_language.replace('_', "-").eq_ignore_ascii_case("en-GB") {
            "en-GB".to_string()
        } else if app.ui.date_time_language.to_ascii_lowercase().starts_with("pt") {
            "pt-BR".to_string()
        } else {
            "en-US".to_string()
        };
        let mut formats = date_formats(&language);
        let format = formats.clone().find(|picture| *picture == app.ui.date_time_format).or_else(|| formats.next()).unwrap_or_default().to_string();
        Self { format, language, update: app.ui.date_time_update }
    }
    /// Engine command parameters corresponding to the current controls.
    pub fn params(&self) -> Value {
        let mut params = json!({"language": self.language, "update": self.update});
        if !self.format.is_empty() {
            params["format"] = Value::String(self.format.clone());
        }
        params
    }

    pub(crate) fn restore_saved_format(&mut self, saved: &str) {
        if wordcraft_engine::cmd::insert::valid_date_picture(saved) {
            self.format = saved.to_string();
        }
    }
}

impl WordForm for DateTimeForm {
    fn key(&self) -> &'static str {
        "dateTime"
    }

    fn title(&self) -> Label {
        word("Date and Time")
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        let original_format = self.format.clone();
        let original_language = self.language.clone();
        Row::new().show(ui, |ui, _| {
            Stack::new().show(ui, |ui, _| {
                Text::new(word("Date formats:")).show(ui);
                let mut formats = date_formats(&self.language);
                let samples: Vec<String> = formats.clone().map(|p| wordcraft_engine::cmd::insert::format_date_in(p, Some(&self.language))).collect();
                let current = formats.clone().position(|p| p == self.format);
                if let Some(at) = list_index(ui, &word("Date formats:"), &samples, current).selected
                    && let Some(picture) = formats.nth(at)
                {
                    self.format = picture.to_string();
                }
            });
            Stack::new().show(ui, |ui, _| {
                let entries = [
                    Entry::new("pt-BR", word("Portuguese (Brazil)")),
                    Entry::new("en-US", word("English (United States)")),
                    Entry::new("en-GB", word("English (United Kingdom)")),
                ];
                let active = entries.iter().filter_map(|entry| entry.value().copied()).find(|tag| *tag == self.language);
                let current = Mixed::Same(active.unwrap_or("en-US"));
                let picked = Field::new(word("Language"))
                    .show(ui, |ui, _| Select::new(word("Language"), Bind::given(current), &entries).show(ui).value().copied())
                    .inner
                    .flatten();
                if let Some(language) = picked
                    && language != self.language
                {
                    self.format = date_formats(language).next().unwrap_or_default().into();
                    self.language = language.into();
                }
                Checkbox::new(Bind::bound(&mut self.update)).label(word("Update automatically")).show(ui);
            });
        });
        // Locale changes select that locale's first preset. Preserve a user-entered picture
        // across the same change while leaving the preset-selection branches untouched.
        if self.language != original_language && !date_formats(&original_language).any(|picture| picture == original_format) {
            self.format = original_format;
        }
        super::text_field(ui, "date-time-custom-format", &word("Custom format"), &mut self.format);
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("insert.dateTime".to_string(), self.params())]
    }

    fn extra_buttons(&self) -> Vec<FooterButton> {
        vec![FooterButton::new(word("Set as Default"), DialogRole::Other).stays_open(true)]
    }

    fn applied(&mut self, app: &mut WordApp, filed: Filed, outcome: Result<&[Value], &str>) {
        if matches!(filed, Filed::Extra(0)) && outcome.is_ok() {
            if self.format.is_empty() {
                app.status(tl!("Defaults were kept. Choose a date format to save new defaults."));
            } else if wordcraft_engine::cmd::insert::valid_date_picture(&self.format) {
                app.ui.date_time_format = self.format.clone();
                app.ui.date_time_language = self.language.clone();
                app.ui.date_time_update = self.update;
                app.status(tl!("Default format saved."));
            } else {
                app.status(tl!("Invalid date format. Default was not changed."));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_time_offers_day_first_date_in_english_without_changing_the_default() {
        let english: Vec<_> = date_formats("en-US").collect();
        let portuguese: Vec<_> = date_formats("pt-BR").collect();
        assert_eq!(english.first(), Some(&"M/d/yyyy"));
        assert_eq!(portuguese.first(), Some(&"dd/MM/yyyy"));
        assert_eq!(english.get(1), Some(&"dd/MM/yyyy"));
        assert_eq!(&english[2..], &DATE_FORMATS[1..]);
        assert_eq!(portuguese.iter().filter(|picture| **picture == "dd/MM/yyyy").count(), 1);

        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.ui.date_time_language = "en-US".into();
        assert_eq!(DateTimeForm::new(&app).format, "M/d/yyyy");

        app.ui.date_time_format = "dd/MM/yyyy".into();
        app.ui.date_time_update = true;
        assert_eq!(DateTimeForm::new(&app).params(), json!({"format": "dd/MM/yyyy", "language": "en-US", "update": true}));
    }

    #[test]
    fn custom_picture_is_sent_and_empty_picture_uses_engine_default() {
        let mut form = DateTimeForm { format: "'Day 'dd/MM/yyyy".into(), language: "en-US".into(), update: false };
        assert_eq!(form.params(), json!({"format": "'Day 'dd/MM/yyyy", "language": "en-US", "update": false}));
        assert_eq!(
            wordcraft_engine::cmd::insert::format_date_parts("'Day 'dddd, dd/MM/yyyy", 2026, 3, 4, (0, 0, 0), 20_516),
            "Day Wednesday, 04/03/2026"
        );
        form.format.clear();
        assert_eq!(form.params(), json!({"language": "en-US", "update": false}));
    }

    #[test]
    fn set_as_default_saves_only_valid_pictures() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.ui.date_time_format = "M/d/yyyy".into();
        let mut form = DateTimeForm { format: "bad\\picture".into(), language: "en-US".into(), update: false };
        form.applied(&mut app, Filed::Extra(0), Ok(&[]));
        assert_eq!(app.ui.date_time_format, "M/d/yyyy");
        assert_eq!(app.status.as_ref().map(|s| s.text.as_str()), Some(tl!("Invalid date format. Default was not changed.")));

        form.format = "'Day 'dd/MM/yyyy".into();
        form.applied(&mut app, Filed::Extra(0), Ok(&[]));
        assert_eq!(app.ui.date_time_format, "'Day 'dd/MM/yyyy");

        form.format.clear();
        form.language = "pt-BR".into();
        form.update = true;
        form.applied(&mut app, Filed::Extra(0), Ok(&[]));
        let mut reopened = DateTimeForm::new(&app);
        reopened.restore_saved_format(&app.ui.date_time_format);
        assert_eq!(reopened.params(), json!({"format": "'Day 'dd/MM/yyyy", "language": "en-US", "update": false}));
        assert_eq!(app.status.as_ref().map(|s| s.text.as_str()), Some(tl!("Defaults were kept. Choose a date format to save new defaults.")));

        form.format = "another".into();
        form.applied(&mut app, Filed::Extra(0), Err("invalid date picture"));
        assert_eq!(app.ui.date_time_format, "'Day 'dd/MM/yyyy");
    }

    #[test]
    fn reopening_restores_valid_custom_picture_and_ignores_invalid_saved_value() {
        let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        let mut form = DateTimeForm::new(&app);
        form.restore_saved_format("'Day 'dd/MM/yyyy");
        assert_eq!(form.format, "'Day 'dd/MM/yyyy");
        form.restore_saved_format("bad\\picture");
        assert_eq!(form.format, "'Day 'dd/MM/yyyy");
    }

    #[test]
    fn date_picture_bounds_match_engine_acceptance() {
        assert!(wordcraft_engine::cmd::insert::valid_date_picture("'Day 'dd/MM/yyyy"));
        assert!(!wordcraft_engine::cmd::insert::valid_date_picture(""));
        assert!(!wordcraft_engine::cmd::insert::valid_date_picture(&"x".repeat(121)));
        assert!(!wordcraft_engine::cmd::insert::valid_date_picture("bad\\picture"));
        assert!(!wordcraft_engine::cmd::insert::valid_date_picture("bad\"picture"));
    }

    #[test]
    fn pseudo_locale_exception_is_limited_to_exact_presets() {
        assert!(is_date_time_preset_picture("M/d/yyyy"));
        assert!(is_date_time_preset_picture("dd/MM/yyyy"));
        assert!(!is_date_time_preset_picture("'Day 'dd/MM/yyyy"));
    }
}
