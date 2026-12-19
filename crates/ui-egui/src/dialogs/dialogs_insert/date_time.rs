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

/// Finnish Gregorian date and time pictures. The quoted suffixes follow CLDR Finnish formatting
/// practice while the formatter supplies standalone weekday and month names.
const FI_DATE_FORMATS: &[&str] = &[
    "d.M.yyyy",
    "dddd'na' d. MMMM'ta' yyyy",
    "dddd d.M.yyyy",
    "d.M.yy",
    "yyyy-MM-dd",
    "d. MMMM'ta' yyyy",
    "d. MMM yyyy",
    "ddd d.M.yyyy",
    "d.M.yyyy H.mm",
    "H.mm",
    "H.mm.ss",
];

/// Offer the day-first numeric picture in the English picker as well.
fn date_formats(language: &str) -> impl Iterator<Item = &'static str> + Clone + use<> {
    let (pictures, extra) = match language {
        "pt-BR" => (PT_DATE_FORMATS, None),
        "fi-FI" => (FI_DATE_FORMATS, None),
        _ => (DATE_FORMATS, Some(DAY_FIRST_DATE)),
    };
    let (default, other) = pictures.split_at(1);
    default.iter().copied().chain(extra).chain(other.iter().copied())
}

/// What the Date and Time preview list shows at the instant `unix`: document values, not
/// interface strings. The i18n audit recognizes these instead of treating month names, dates and
/// times as labels.
#[cfg(test)]
pub(crate) fn date_time_previews_at(unix: u64) -> impl Iterator<Item = String> {
    let offset = wordcraft_engine::cmd::local_offset_secs(unix);
    ["pt-BR", "fi-FI", "en-US"].into_iter().flat_map(move |lang| {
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
            if crate::i18n::current().code().to_ascii_lowercase().starts_with("pt") { "pt-BR" } else { "en-US" }
        } else {
            let primary = app.ui.date_time_language.trim().split(['-', '_']).next().unwrap_or_default();
            if primary.eq_ignore_ascii_case("pt") {
                "pt-BR"
            } else if primary.eq_ignore_ascii_case("fi") {
                "fi-FI"
            } else {
                "en-US"
            }
        }
        .to_string();
        let mut formats = date_formats(&language);
        let format = formats.clone().find(|picture| *picture == app.ui.date_time_format).or_else(|| formats.next()).unwrap_or_default().to_string();
        Self { format, language, update: app.ui.date_time_update }
    }
    /// Engine command parameters corresponding to the current controls.
    pub fn params(&self) -> Value {
        json!({"format": self.format, "language": self.language, "update": self.update})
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
                    Entry::new(0u8, word("Portuguese (Brazil)")),
                    Entry::new(1u8, word("Finnish")),
                    Entry::new(2u8, word("English (United States)")),
                ];
                let current = Mixed::Same(match self.language.as_str() {
                    "pt-BR" => 0u8,
                    "fi-FI" => 1u8,
                    _ => 2u8,
                });
                let picked = Field::new(word("Language"))
                    .show(ui, |ui, _| Select::new(word("Language"), Bind::given(current), &entries).show(ui).value().copied())
                    .inner
                    .flatten();
                // A language change starts the format over from that language's first picture.
                match picked {
                    Some(0) if self.language != "pt-BR" => {
                        self.language = "pt-BR".into();
                        self.format = PT_DATE_FORMATS[0].into();
                    }
                    Some(1) if self.language != "fi-FI" => {
                        self.language = "fi-FI".into();
                        self.format = FI_DATE_FORMATS[0].into();
                    }
                    Some(2) if self.language != "en-US" => {
                        self.language = "en-US".into();
                        self.format = DATE_FORMATS[0].into();
                    }
                    _ => {}
                }
                Checkbox::new(Bind::bound(&mut self.update)).label(word("Update automatically")).show(ui);
            });
        });
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("insert.dateTime".to_string(), self.params())]
    }

    fn extra_buttons(&self) -> Vec<FooterButton> {
        vec![FooterButton::new(word("Set as Default"), DialogRole::Other).stays_open(true)]
    }

    fn applied(&mut self, app: &mut WordApp, filed: Filed, _outcome: Result<&[Value], &str>) {
        if matches!(filed, Filed::Extra(0)) {
            app.ui.date_time_format = self.format.clone();
            app.ui.date_time_language = self.language.clone();
            app.ui.date_time_update = self.update;
            app.status(tl!("Default format saved."));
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
    fn finnish_date_time_is_selectable_independently_and_uses_finnish_pictures() {
        let finnish: Vec<_> = date_formats("fi-FI").collect();
        assert_eq!(finnish[0], "d.M.yyyy");
        assert!(finnish.contains(&"dddd'na' d. MMMM'ta' yyyy"));
        assert!(finnish.contains(&"H.mm"));

        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        for alias in ["fi", "fi_FI", "FI-fi"] {
            app.ui.date_time_language = alias.into();
            let form = DateTimeForm::new(&app);
            assert_eq!(form.language, "fi-FI");
            assert_eq!(form.format, "d.M.yyyy");
            assert_eq!(form.params()["language"], "fi-FI");
        }
        for tag in ["fil", "fil-PH"] {
            app.ui.date_time_language = tag.into();
            let form = DateTimeForm::new(&app);
            assert_eq!(form.params()["language"], "en-US");
            assert_eq!(form.format, "M/d/yyyy");
        }
    }
}
