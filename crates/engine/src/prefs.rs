use serde::{Deserialize, Serialize};

/// Editing preferences that persist between runs (the front end saves and restores them).
/// File › Options sets most of them (`file.options`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    /// Word Count includes text boxes, footnotes and endnotes (Word's default).
    pub count_notes: bool,
    /// On-screen paper for pages without a document background; excluded from saved documents.
    #[serde(deserialize_with = "lenient_paper_color")]
    pub paper_color: crate::cmd::view::PaperColor,
    /// How the edges of page text are smoothed on screen (`view.textSmoothing`); excluded from
    /// saved documents.
    #[serde(deserialize_with = "lenient_text_smoothing")]
    pub text_smoothing: crate::cmd::view::TextSmoothing,
    /// Track Changes Options: what markup shows and how revisions are drawn (per user, as in
    /// Word).
    pub markup: wordcraft_layout::display::MarkupOptions,
    /// File › Print / Export: Print Markup. PDFs, prints and page images show comments in
    /// balloons beside each page and tracked changes as marked up; HTML, Markdown and text
    /// copies end with the comments (`file.printMarkup`).
    pub print_markup: bool,
    /// Language › Detect language automatically (per user, as in Word).
    pub detect_language: bool,
    /// Set Proofing Language › Set As Default: overrides the interface language for future
    /// blank documents and plain text. Older preferences keep following the interface.
    #[serde(deserialize_with = "lenient_default_language")]
    pub default_language: Option<String>,
    /// Typing over a selection replaces it; off, the typed text goes in front of it.
    pub typing_replaces_selection: bool,
    /// Paste adds the space missing between a sentence's punctuation and the words pasted after
    /// it (`word3.` + `word4` → `word3. word4`, #6931), as Word does with its paste spacing option
    /// on. Off, pasted text goes in exactly as copied, which suits code, addresses and data.
    pub paste_adjusts_spacing: bool,
    /// The Insert key switches overtype on and off.
    pub insert_key_overtype: bool,
    /// Home › Paragraph › Numbering and Bullets leave blank paragraphs unnumbered when applying a list.
    pub skip_blank_list_paragraphs: bool,
    /// Overtype: typed characters replace the ones after the caret.
    pub overtype: bool,
    /// Preferred zoom for new/opened documents; absent keeps the existing view behavior.
    #[serde(deserialize_with = "lenient_default_zoom")]
    pub default_zoom: Option<wordcraft_doc::Zoom>,
    /// Prefer `default_zoom` even when the document records a zoom of its own.
    pub override_document_zoom: bool,
    /// The unit rulers and dialogs show lengths in, when the user chose one (File › Options ›
    /// Advanced › Measurement units); `None` follows the region ([`Session::units`]). Saved under
    /// a new key; an older `units` value other than inches (the old default) carries over on load.
    #[serde(rename = "measurementUnits")]
    pub units: Option<wordcraft_geom::Unit>,
    /// The region the user chose for new documents, units and the decimal separator (a locale
    /// tag like `pl-PL`, File › Options › Advanced › Region); `None` follows the system.
    pub region: Option<String>,
    /// A folder searched for Hunspell dictionaries before the system locations (File › Options ›
    /// Language, #1063): an app started from Finder or the Dock doesn't see
    /// `WORDCRAFT_DICTIONARIES`. `None` means no configured folder.
    pub dictionaries_folder: Option<String>,
    /// A custom dictionary file (.dic or plain text) used for custom words (File › Options › Proofing, #5840).
    /// `None`: the default `custom-dictionary.txt` in the settings folder.
    pub custom_dictionary: Option<String>,
    /// The user templates folder File › New lists personal templates from and Save as Word
    /// Template starts in (File › Options › Advanced › File locations, #2852). `None`: the app's
    /// own `Templates` folder in its settings folder.
    pub user_templates_folder: Option<String>,
    /// The folder Open and Save As start in when nothing names a better one (File › Options ›
    /// Save › Default local file location, #6721). `None`: the system dialog's own choice.
    pub default_file_location: Option<String>,
    /// Formatting marks shown even while Show/Hide ¶ is off.
    pub marks: wordcraft_layout::display::FormattingMarks,
    /// Mark grammar errors as you type (with Check spelling as you type on).
    pub mark_grammar: bool,
    /// Check spelling as you type (File › Options › Proofing). The live value is
    /// `ViewState::proofing`; this is the copy that is saved and restored (#1792).
    pub check_spelling: bool,
    /// Read Mode's Page Color. The live value is `ViewState::read_page_color`.
    #[serde(deserialize_with = "lenient_read_page_color")]
    pub read_page_color: crate::cmd::view::ReadPageColor,
    pub ignore_uppercase: bool,
    pub ignore_numbers: bool,
    pub ignore_internet: bool,
    /// AutoCorrect Options: replacements, capitalization and AutoFormat As You Type (per user, as
    /// in Word). A damaged saved value reads as the defaults.
    #[serde(deserialize_with = "crate::cmd::tools::lenient_autocorrect")]
    pub autocorrect: crate::cmd::tools::AutoCorrectPrefs,
    /// File › Options › Advanced › Picture memory limit: the MiB one picture may take to decode
    /// ([`wordcraft_geom::decode_budget`]). Pictures that need more show as a grey box. Applied
    /// with [`Prefs::apply_picture_memory`]; a saved value out of range is brought within it.
    #[serde(rename = "pictureMemoryMiB")]
    pub picture_memory_mib: u64,
}

impl Default for Prefs {
    /// Start with standard editing preferences and no user override for document zoom.
    fn default() -> Self {
        Prefs {
            paper_color: Default::default(),
            text_smoothing: Default::default(),
            count_notes: true,
            markup: Default::default(),
            print_markup: false,
            typing_replaces_selection: true,
            paste_adjusts_spacing: true,
            insert_key_overtype: false,
            skip_blank_list_paragraphs: true,
            overtype: false,
            default_zoom: None,
            override_document_zoom: false,
            units: Default::default(),
            region: None,
            dictionaries_folder: None,
            custom_dictionary: None,
            user_templates_folder: None,
            default_file_location: None,
            marks: Default::default(),
            mark_grammar: true,
            check_spelling: true,
            read_page_color: Default::default(),
            ignore_uppercase: true,
            ignore_numbers: true,
            ignore_internet: true,
            detect_language: true,
            default_language: None,
            autocorrect: Default::default(),
            picture_memory_mib: wordcraft_geom::MAX_DECODED_BYTES / MIB,
        }
    }
}

/// Bytes in a MiB, the unit of [`Prefs::picture_memory_mib`].
pub const MIB: u64 = 1024 * 1024;

/// The setting in MiB for a decode budget of `bytes`, rounded up so that it sets that budget again.
pub fn picture_memory_mib(bytes: u64) -> u64 {
    bytes.div_ceil(MIB)
}

/// A damaged saved zoom must not discard the remaining editing preferences.
fn lenient_default_zoom<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<wordcraft_doc::Zoom>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value::<wordcraft_doc::Zoom>(value).ok().filter(|z| (10..=500).contains(&z.percent)))
}

impl Prefs {
    /// Makes [`Prefs::picture_memory_mib`] the decode budget pictures are drawn and edited within,
    /// and keeps the value it was brought to.
    pub fn apply_picture_memory(&mut self) {
        let bytes = wordcraft_geom::set_decode_budget(self.picture_memory_mib.saturating_mul(MIB));
        self.picture_memory_mib = picture_memory_mib(bytes);
    }

    /// What the spelling check skips.
    pub fn spelling(&self) -> wordcraft_proof::Options {
        wordcraft_proof::Options {
            ignore_uppercase: self.ignore_uppercase,
            ignore_numbers: self.ignore_numbers,
            ignore_internet: self.ignore_internet,
        }
    }
}

/// Ignore malformed saved language tags without discarding the other preferences.
fn lenient_default_language<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(value.as_str().and_then(wordcraft_proof::lang::normalize_tag))
}

fn lenient_paper_color<'de, D: serde::Deserializer<'de>>(d: D) -> Result<crate::cmd::view::PaperColor, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Ignore an invalid saved text smoothing without discarding other preferences.
fn lenient_text_smoothing<'de, D: serde::Deserializer<'de>>(d: D) -> Result<crate::cmd::view::TextSmoothing, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Ignore an invalid saved Page Color without discarding other preferences.
fn lenient_read_page_color<'de, D: serde::Deserializer<'de>>(d: D) -> Result<crate::cmd::view::ReadPageColor, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::Prefs;
    use crate::cmd::view::ReadPageColor;

    #[test]
    fn read_page_color_loads_from_old_and_damaged_prefs() {
        let old: Prefs = serde_json::from_str(r#"{"checkSpelling":false}"#).unwrap();
        assert_eq!(old.read_page_color, ReadPageColor::None);
        assert!(!old.check_spelling);
        for bad in [r#"{"readPageColor":"unknown","checkSpelling":false}"#, r#"{"readPageColor":42,"checkSpelling":false}"#] {
            let prefs: Prefs = serde_json::from_str(bad).unwrap();
            assert_eq!(prefs.read_page_color, ReadPageColor::None);
            assert!(!prefs.check_spelling);
        }
        let saved: Prefs = serde_json::from_str(r#"{"readPageColor":"sepia"}"#).unwrap();
        assert_eq!(saved.read_page_color, ReadPageColor::Sepia);
        assert_eq!(serde_json::to_value(saved).unwrap()["readPageColor"], "sepia");
    }
}
