//! PDF/UA: the krilla configuration and why a document can't conform, readably.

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
pub(crate) fn refusal(part: PdfUa, problems: impl IntoIterator<Item = String>) -> PdfError {
    let mut seen: Vec<String> = Vec::new();
    let mut total = 0usize;
    for line in problems {
        if seen.contains(&line) {
            continue;
        }
        total = total.saturating_add(1);
        if seen.len() < SHOWN {
            seen.push(line);
        }
    }
    let mut msg = format!("the document can't be saved as {}: {}", part.name(), seen.join("; "));
    if total > seen.len() {
        msg.push_str(&format!(" (and {} more)", total - seen.len()));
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
