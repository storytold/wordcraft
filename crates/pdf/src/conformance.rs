//! PDF/UA: the krilla configuration and why a document can't conform, readably.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::exporter::Exporter;
use super::options::{PdfError, PdfUa};
use super::{krilla, write};
use krilla::configure::{Accessibility, Configuration, ConfigurationBuilder, PdfVersion, ValidationError};

/// How many distinct problems a refusal names before it counts the rest.
const SHOWN: usize = 5;

/// The krilla configuration for `part`: PDF 1.7 with its validator.
pub(crate) fn configuration(part: PdfUa) -> Result<Configuration, PdfError> {
    let accessibility = match part {
        PdfUa::Ua1 => Accessibility::UA1,
    };
    write::guard(|| {
        ConfigurationBuilder::new()
            .with_version(PdfVersion::Pdf17)
            .with_accessibility_validator(accessibility)
            .finish()
            .map_err(|e| PdfError::Write(format!("{e:?}")))
    })
}

/// A refusal naming each distinct problem once, the first few, and how many more there are.
///
/// Every distinct problem is remembered by its hash, not only the ones shown, so a repeat of the
/// sixth is not counted again.
pub(crate) fn refusal(part: PdfUa, problems: impl IntoIterator<Item = String>) -> PdfError {
    let mut distinct: HashSet<u64> = HashSet::new();
    let mut shown: Vec<String> = Vec::new();
    for line in problems {
        let mut hasher = DefaultHasher::new();
        line.hash(&mut hasher);
        if !distinct.insert(hasher.finish()) {
            continue;
        }
        if shown.len() < SHOWN {
            shown.push(line);
        }
    }
    let mut msg = format!("the document can't be saved as {}: {}", part.name(), shown.join("; "));
    let more = distinct.len().saturating_sub(shown.len());
    if more > 0 {
        msg.push_str(&format!(" (and {more} more)"));
    }
    PdfError::Conformance(msg)
}

impl Exporter<'_> {
    /// The face a krilla font was made from, by name.
    fn font_name(&self, font: &krilla::text::Font) -> String {
        match self.fonts.values().find(|(_, f)| f.as_ref() == Some(font)) {
            Some((face, _)) => format!("the font {} {}", face.family, face.style),
            None => "a font".to_string(),
        }
    }

    /// What a krilla validation error means for the person exporting.
    pub(crate) fn describe(&self, error: &ValidationError) -> String {
        let text = |t: &str| t.chars().take(40).collect::<String>();
        match error {
            ValidationError::NoDocumentTitle => "the document has no title (File › Info › Properties)".to_string(),
            ValidationError::MissingAltText(_) => "a picture, shape or chart has no alt text".to_string(),
            ValidationError::MissingHeadingTitle => "a heading has no text".to_string(),
            ValidationError::MissingAnnotationAltText(_) => "a link has no description".to_string(),
            ValidationError::ContainsNotDefGlyph(font, _, t) => format!("{} has no glyph for \"{}\"", self.font_name(font), text(t)),
            ValidationError::NoCodepointMapping(font, glyph, _) => {
                format!("glyph {} of {} has no Unicode text", glyph.to_u32(), self.font_name(font))
            }
            ValidationError::InvalidCodepointMapping(font, _, c, _) => {
                format!("{} maps a glyph to the invalid character U+{:04X}", self.font_name(font), u32::from(*c))
            }
            ValidationError::RestrictedLicense(font) => format!("the licence of {} does not allow embedding it", self.font_name(font)),
            ValidationError::MissingTagging => "the PDF has no structure tree".to_string(),
            ValidationError::EmbeddedPDF(_) => "an embedded PDF can't be checked".to_string(),
            other => format!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(problems: Vec<String>) -> String {
        match refusal(PdfUa::Ua1, problems) {
            PdfError::Conformance(m) => m,
            other => panic!("not a conformance refusal: {other:?}"),
        }
    }

    /// Repeats of a problem past the first five shown are one problem, not one per repeat.
    #[test]
    fn repeats_beyond_the_shown_count_once() {
        let mut problems: Vec<String> = (1..=7).map(|n| format!("problem {n}")).collect();
        problems.extend(std::iter::repeat_n("problem 6".to_string(), 50));
        problems.extend(std::iter::repeat_n("problem 1".to_string(), 50));
        let m = message(problems);
        assert!(m.ends_with(" (and 2 more)"), "{m}");
        assert!(m.contains("problem 5") && !m.contains("problem 6"), "{m}");
    }

    /// Five distinct problems, however often repeated, are all shown with nothing more to count.
    #[test]
    fn five_distinct_problems_have_no_remainder() {
        let problems: Vec<String> = (0..40).map(|n| format!("problem {}", n % 5)).collect();
        let m = message(problems);
        assert!(!m.contains("more)"), "{m}");
    }
}
