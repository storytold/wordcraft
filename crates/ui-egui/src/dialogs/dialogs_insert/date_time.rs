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
use wordcraft_engine::cmd::insert::DATE_LANGUAGES;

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

const DE_DATE_FORMATS: &[&str] =
    &["dd.MM.yyyy", "dddd, d. MMMM yyyy", "d. MMMM yyyy", "dd.MM.yy", "yyyy-MM-dd", "MMM yyyy", "dd.MM.yyyy HH:mm", "HH:mm", "HH:mm:ss"];

fn date_formats(language: &str) -> impl Iterator<Item = &'static str> + Clone + use<> {
    let (pictures, extra) = match language {
        "pt-BR" => (PT_DATE_FORMATS, None),
        "de-DE" | "de-AT" | "de-CH" => (DE_DATE_FORMATS, None),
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
    DATE_LANGUAGES.into_iter().flat_map(move |lang| {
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
        let tag = if app.ui.date_time_language.is_empty() { crate::i18n::current().code() } else { &app.ui.date_time_language };
        let region = wordcraft_geom::Region::from_tag(tag);
        let language = DATE_LANGUAGES
            .into_iter()
            .find(|tag| tag.split_once('-') == Some((region.language.as_str(), region.territory.as_str())))
            .or_else(|| DATE_LANGUAGES.into_iter().find(|tag| tag.split_once('-').is_some_and(|(lang, _)| lang == region.language)))
            .unwrap_or("en-US");
        let mut formats = date_formats(language);
        let format = formats.clone().find(|picture| *picture == app.ui.date_time_format).or_else(|| formats.next()).unwrap_or_default().to_string();
        Self { format, language: language.into(), update: app.ui.date_time_update }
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
                let entries = DATE_LANGUAGES.map(|tag| Entry::new(tag.to_string(), crate::ribbon::display_name(Some(tag))));
                let picked = Field::new(word("Language"))
                    .show(ui, |ui, _| {
                        Select::new(word("Language"), Bind::given(Mixed::Same(self.language.clone())), &entries).show(ui).value().cloned()
                    })
                    .inner
                    .flatten();
                // A language change starts the format over from that language's first picture.
                if let Some(language) = picked.filter(|lang| lang != &self.language) {
                    self.format = date_formats(&language).next().unwrap_or_default().into();
                    self.language = language;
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
}
