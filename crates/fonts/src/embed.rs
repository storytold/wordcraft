//! The font files a document can embed (ECMA-376 Part 1 §17.8): the installed faces of a
//! family whose licence allows embedding.

use crate::fontdb::FontDb;

/// The faces of a font, as the file formats that embed fonts name them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

/// The four faces of a font, with the style names they have.
const FACES: [(Face, &str); 4] = [(Face::Regular, "Regular"), (Face::Bold, "Bold"), (Face::Italic, "Italic"), (Face::BoldItalic, "Bold Italic")];

/// The files of the installed faces of `family` that may be embedded: the Regular, Bold, Italic
/// and Bold Italic faces the system has, whose licence allows embedding. A face whose licence
/// forbids embedding, a collection font (several fonts in one file) and a CFF-outline font are
/// left out.
pub fn embeddable_faces(family: &str) -> Vec<(Face, Vec<u8>)> {
    let db = FontDb::global();
    let mut out = Vec::new();
    for (face, style) in FACES {
        let Some(f) = db.exact_face(family, style) else { continue };
        let bytes = f.data();
        // A collection holds several fonts in one file; a document embeds one font file.
        if bytes.starts_with(b"ttcf") {
            continue;
        }
        let Ok(decoded) = crate::fontdb::decode_font_file(bytes) else { continue };
        // The font's licence (`fsType`): a font that may not be embedded, or only as bitmaps,
        // is left out. A font that may only be embedded whole is fine: whole files are embedded.
        match craft_font_catalog::subset_embedding(&decoded, f.index()) {
            craft_font_catalog::SubsetEmbedding::Allowed | craft_font_catalog::SubsetEmbedding::NoSubsetting => {}
            _ => continue,
        }
        out.push((face, decoded));
    }
    out
}
